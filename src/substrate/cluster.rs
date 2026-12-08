//! PRD #2662: the Kubernetes side of a Substrate connection, as Substrate
//! v1.0.1's own client (`kubectl ate`) does it.
//!
//! - **The CA** that signs the control API's and the router's serving
//!   certificates is published as `ClusterTrustBundle`s labelled
//!   `podcert.ate.dev/canarying=live` for the signer
//!   `servicedns.podcert.ate.dev/identity` ([`serving_ca`]).
//! - **A control API token**, when the user gives no token file, is minted
//!   with a `TokenRequest` for the `ate-client` service account in
//!   `ate-system`, with the control API's service name as its audience
//!   ([`mint_control_api_token`]).
//! - **The router identity** is a client certificate from Substrate's
//!   podidentity signer, obtained by creating a `PodCertificateRequest` in
//!   `ate-system` for the `atenet-client` service account, naming a pod that
//!   does not exist ([`request_router_identity`]). The router allows that
//!   service account's SPIFFE ID, and does no per-atespace check: the
//!   identity reaches every actor in the cluster (agreed design decision 3).
//!   The private key is generated here, held in memory and not sent: the
//!   request carries only its public half. The request is deleted again once
//!   the signer answered or gave up ([`IdentityAttempt::not_deleted`] says
//!   when that delete failed).

use std::time::{Duration, Instant};

use super::kube::{KubeClient, KubeError, clean};

/// Substrate's system namespace.
pub const SYSTEM_NAMESPACE: &str = "ate-system";
/// The control API's Service, whose DNS name its certificate carries.
pub const API_SERVICE: &str = "api";
/// The router's Service, whose DNS name its certificate carries.
pub const ROUTER_SERVICE: &str = "atenet-router";
/// The service account a minted control API token is for.
pub const CLIENT_SERVICE_ACCOUNT: &str = "ate-client";
/// The service account the router identity is requested for.
pub const ROUTER_CLIENT_SERVICE_ACCOUNT: &str = "atenet-client";
/// The signer of serving certificates.
pub const SERVICE_DNS_SIGNER: &str = "servicedns.podcert.ate.dev/identity";
/// The signer of the router identity.
pub const POD_IDENTITY_SIGNER: &str = "podidentity.podcert.ate.dev/identity";
const LIVE_BUNDLE_SELECTOR: &str = "podcert.ate.dev%2Fcanarying%3Dlive";
/// The name prefix of the deck's `PodCertificateRequest`s, so a cluster
/// admin can tell who made one.
pub const REQUESTER: &str = "dot-agent-deck";

/// The DNS name on the control API's certificate.
pub fn control_api_server_name() -> String {
    format!("{API_SERVICE}.{SYSTEM_NAMESPACE}.svc")
}

/// The DNS name on the router's certificate.
pub fn router_server_name() -> String {
    format!("{ROUTER_SERVICE}.{SYSTEM_NAMESPACE}.svc")
}

/// The SPIFFE ID the router identity carries.
pub fn router_identity_spiffe_id() -> String {
    format!("spiffe://cluster.local/ns/{SYSTEM_NAMESPACE}/sa/{ROUTER_CLIENT_SERVICE_ACCOUNT}")
}

/// The principal a minted control API token authenticates as.
pub fn minted_token_principal() -> String {
    format!("system:serviceaccount:{SYSTEM_NAMESPACE}:{CLIENT_SERVICE_ACCOUNT}")
}

/// The PEM bundle of the CA that signs Substrate's serving certificates.
pub async fn serving_ca(kube: &KubeClient) -> Result<Vec<u8>, KubeError> {
    let mut last = None;
    for version in ["v1", "v1beta1"] {
        let path = format!(
            "/apis/certificates.k8s.io/{version}/clustertrustbundles?labelSelector={LIVE_BUNDLE_SELECTOR}"
        );
        match kube
            .get(&path, "listing Substrate's ClusterTrustBundles")
            .await
        {
            Ok(list) => {
                let pem: Vec<u8> = list["items"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|i| i["spec"]["signerName"].as_str() == Some(SERVICE_DNS_SIGNER))
                    .filter_map(|i| i["spec"]["trustBundle"].as_str())
                    .flat_map(|b| b.bytes().chain(std::iter::once(b'\n')))
                    .collect();
                if pem.is_empty() {
                    return Err(KubeError::NotFound(format!(
                        "no live ClusterTrustBundle for {SERVICE_DNS_SIGNER}: is Substrate installed in this cluster?"
                    )));
                }
                return Ok(pem);
            }
            Err(KubeError::NotFound(why)) => last = Some(KubeError::NotFound(why)),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| {
        KubeError::NotFound("the cluster serves no ClusterTrustBundle API".into())
    }))
}

/// A control API token for `ate-client`, valid for an hour. Held in memory
/// only.
pub async fn mint_control_api_token(kube: &KubeClient) -> Result<String, KubeError> {
    let body = serde_json::json!({
        "apiVersion": "authentication.k8s.io/v1",
        "kind": "TokenRequest",
        "spec": {"audiences": [control_api_server_name()], "expirationSeconds": 3600},
    });
    let path = format!(
        "/api/v1/namespaces/{SYSTEM_NAMESPACE}/serviceaccounts/{CLIENT_SERVICE_ACCOUNT}/token"
    );
    let resp = kube
        .post(&path, &body, "minting a control API token for ate-client")
        .await?;
    resp["status"]["token"]
        .as_str()
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .ok_or_else(|| KubeError::Api("the TokenRequest answered no token".into()))
}

/// A router client identity: the certificate chain and its private key.
pub struct RouterIdentity {
    /// DER certificates, leaf first.
    pub chain: Vec<Vec<u8>>,
    /// The PKCS#8 DER private key, generated here.
    pub key_pkcs8: Vec<u8>,
    /// How long it took the signer to issue it.
    pub issued_in: Duration,
}

impl std::fmt::Debug for RouterIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RouterIdentity")
            .field("certificates", &self.chain.len())
            .finish_non_exhaustive()
    }
}

/// Why the router identity could not be obtained, beyond the Kubernetes
/// call failing.
#[derive(Debug)]
pub enum IdentityError {
    Kube(KubeError),
    /// The cluster serves no `PodCertificateRequest` API.
    NoApi,
    /// The signer refused it (`Denied` or `Failed`).
    Refused(String),
    /// The signer did not answer within the timeout.
    TimedOut(Duration),
    /// Generating the key or reading the answer failed.
    Local(String),
}

fn uuid_v4() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("OS randomness is unavailable");
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: Vec<String> = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        h[0..4].concat(),
        h[4..6].concat(),
        h[6..8].concat(),
        h[8..10].concat(),
        h[10..16].concat()
    )
}

/// What [`request_router_identity`] got, and whether it cleaned up.
#[derive(Debug)]
pub struct IdentityAttempt {
    pub result: Result<RouterIdentity, IdentityError>,
    /// The request it created and could not delete, with why: `None` when
    /// it deleted it, or created none.
    pub not_deleted: Option<NotDeleted>,
}

/// A `PodCertificateRequest` the check created and could not delete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotDeleted {
    /// Its name in [`SYSTEM_NAMESPACE`].
    pub name: String,
    pub error: KubeError,
}

/// Deletes the request it names when dropped before [`Self::delete`] ran —
/// the check was cancelled while it waited for the signer — on a task of its
/// own, best effort: a runtime that is shutting down may not run it.
struct DeleteOnDrop {
    kube: Option<KubeClient>,
    item: String,
}

impl DeleteOnDrop {
    /// Delete the request now, answering why it could not be.
    async fn delete(mut self) -> Result<(), KubeError> {
        let kube = self.kube.take().expect("delete runs once");
        kube.delete(&self.item, "deleting the PodCertificateRequest")
            .await
            .map(|_| ())
    }
}

impl Drop for DeleteOnDrop {
    fn drop(&mut self) {
        if let (Some(kube), Ok(handle)) = (self.kube.take(), tokio::runtime::Handle::try_current())
        {
            let item = std::mem::take(&mut self.item);
            handle.spawn(async move {
                let _ = kube
                    .delete(&item, "deleting the PodCertificateRequest")
                    .await;
            });
        }
    }
}

/// Request a router identity and wait up to `timeout` for the signer, then
/// delete the request, whatever the signer answered.
pub async fn request_router_identity(kube: &KubeClient, timeout: Duration) -> IdentityAttempt {
    let mut created = None;
    let result = request_and_wait(kube, timeout, &mut created).await;
    let not_deleted = match created {
        None => None,
        Some((name, guard)) => guard
            .delete()
            .await
            .err()
            .map(|error| NotDeleted { name, error }),
    };
    IdentityAttempt {
        result,
        not_deleted,
    }
}

async fn request_and_wait(
    kube: &KubeClient,
    timeout: Duration,
    created_request: &mut Option<(String, DeleteOnDrop)>,
) -> Result<RouterIdentity, IdentityError> {
    let version = if kube
        .serves("certificates.k8s.io/v1", "podcertificaterequests")
        .await
        .map_err(IdentityError::Kube)?
    {
        "v1"
    } else if kube
        .serves("certificates.k8s.io/v1beta1", "podcertificaterequests")
        .await
        .map_err(IdentityError::Kube)?
    {
        "v1beta1"
    } else {
        return Err(IdentityError::NoApi);
    };

    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)
        .map_err(|e| IdentityError::Local(format!("generating a key: {e}")))?;
    let mut params = rcgen::CertificateParams::default();
    params.distinguished_name = rcgen::DistinguishedName::new();
    let csr = params
        .serialize_request(&key)
        .map_err(|e| IdentityError::Local(format!("creating the certificate request: {e}")))?;
    let stub = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, csr.der());

    let base = format!(
        "/apis/certificates.k8s.io/{version}/namespaces/{SYSTEM_NAMESPACE}/podcertificaterequests"
    );
    let body = serde_json::json!({
        "apiVersion": format!("certificates.k8s.io/{version}"),
        "kind": "PodCertificateRequest",
        "metadata": {"generateName": format!("{REQUESTER}-"), "namespace": SYSTEM_NAMESPACE},
        "spec": {
            "signerName": POD_IDENTITY_SIGNER,
            "podName": REQUESTER,
            "podUID": uuid_v4(),
            "serviceAccountName": ROUTER_CLIENT_SERVICE_ACCOUNT,
            "serviceAccountUID": uuid_v4(),
            "nodeName": REQUESTER,
            "nodeUID": uuid_v4(),
            "maxExpirationSeconds": 24 * 60 * 60,
            "stubPKCS10Request": stub,
        },
    });
    let started = Instant::now();
    let created = kube
        .post(
            &base,
            &body,
            "creating a PodCertificateRequest in ate-system",
        )
        .await
        .map_err(IdentityError::Kube)?;
    let name = created["metadata"]["name"]
        .as_str()
        .ok_or_else(|| IdentityError::Local("the created request has no name".into()))?
        .to_string();
    let item = format!("{base}/{name}");
    *created_request = Some((
        name,
        DeleteOnDrop {
            kube: Some(kube.clone()),
            item: item.clone(),
        },
    ));
    let chain_pem = wait_issued(kube, &item, started, timeout).await?;

    use rustls::pki_types::{CertificateDer, pem::PemObject as _};
    let chain: Vec<Vec<u8>> = CertificateDer::pem_slice_iter(chain_pem.as_bytes())
        .filter_map(Result::ok)
        .map(|c| c.to_vec())
        .collect();
    if chain.is_empty() {
        return Err(IdentityError::Local(
            "the request was issued with no certificate".into(),
        ));
    }
    Ok(RouterIdentity {
        chain,
        key_pkcs8: key.serialize_der(),
        issued_in: started.elapsed(),
    })
}

async fn wait_issued(
    kube: &KubeClient,
    item: &str,
    started: Instant,
    timeout: Duration,
) -> Result<String, IdentityError> {
    loop {
        let pcr = kube
            .get(item, "reading the PodCertificateRequest")
            .await
            .map_err(IdentityError::Kube)?;
        for c in pcr["status"]["conditions"].as_array().into_iter().flatten() {
            if c["status"].as_str() != Some("True") {
                continue;
            }
            match c["type"].as_str() {
                Some("Issued") => {
                    return pcr["status"]["certificateChain"]
                        .as_str()
                        .map(str::to_string)
                        .ok_or_else(|| {
                            IdentityError::Local("issued with no certificate chain".into())
                        });
                }
                Some(kind @ ("Denied" | "Failed")) => {
                    let reason = clean(c["reason"].as_str().unwrap_or(""), 100);
                    let message = clean(c["message"].as_str().unwrap_or(""), 300);
                    return Err(IdentityError::Refused(format!(
                        "{kind}: {reason}: {message}"
                    )));
                }
                _ => {}
            }
        }
        if started.elapsed() >= timeout {
            return Err(IdentityError::TimedOut(timeout));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}
