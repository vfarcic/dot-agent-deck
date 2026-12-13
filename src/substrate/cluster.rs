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
//!   request carries only its public half. The request's name is chosen here
//!   before it is sent ([`request_name`]), so a create whose reply is lost
//!   can still be deleted by that name. The request is deleted again once
//!   the signer answered or gave up, or once its create failed in a way that
//!   does not prove nothing was stored ([`IdentityAttempt::not_deleted`] says
//!   when that delete failed). Every delete carries the request's UID as a
//!   precondition, so a retried delete cannot remove a replacement under the
//!   same name; when the create's reply was lost, the request under the name
//!   is deleted only once its `spec.podUID`, generated here, proves it the
//!   check's, and a request not found yet is looked for again until
//!   [`RECONCILE_LIMIT`], since the create may still be in flight. The create
//!   and the wait for the signer share one deadline; the delete has a bound
//!   of its own ([`DELETE_TIMEOUT`]), past which it goes on in the
//!   background.
//!   While a request may exist, its name is in the caller's
//!   [`OutstandingRequest`], so a check cancelled at its own deadline can
//!   still name it.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;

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

/// A fresh name for one of the check's `PodCertificateRequest`s:
/// [`REQUESTER`], then 16 random lowercase hex digits. Chosen before the
/// create is sent, so the check knows what to delete even when the create's
/// reply never arrives.
pub fn request_name() -> String {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).expect("OS randomness is unavailable");
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{REQUESTER}-{hex}")
}

/// How long deleting the check's request may take once the identity is
/// settled. A delete still unanswered then is reported as unconfirmed, and
/// goes on in the background.
pub const DELETE_TIMEOUT: Duration = Duration::from_secs(10);

/// Whether a failed create proves the request was not stored: the API server
/// refused it before storing it (the credentials, a permission, the API not
/// there), or refused it because an object of that name already exists
/// (409), which is someone else's and must not be deleted. Anything else —
/// no answer, a timeout, a server error, an answer that is not the API's —
/// leaves it unknown, and the check deletes the name it chose.
fn create_refused(error: &KubeError) -> bool {
    matches!(
        error,
        KubeError::Unauthorized(_)
            | KubeError::Forbidden(_)
            | KubeError::NotFound(_)
            | KubeError::Conflict(_)
    )
}

/// The name of the check's `PodCertificateRequest` while it may exist in the
/// cluster and its delete has not answered: set before the create is sent,
/// cleared once the create is known to have stored nothing or the delete
/// answered. Shared with the caller, so a check cancelled at its own
/// deadline can still name the request whose delete is unconfirmed.
#[derive(Debug, Clone, Default)]
pub struct OutstandingRequest(Arc<Mutex<Option<String>>>);

impl OutstandingRequest {
    fn set(&self, name: Option<String>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = name;
    }

    /// The request that may still exist, if any.
    pub fn name(&self) -> Option<String> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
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

/// How long after its create was sent the check goes on looking for a
/// request whose create was never confirmed: a create still being processed
/// by the API server when the check gave up on it can store the request
/// after a first look found nothing. Past this, a request that was never
/// seen is reported, not assumed gone. Longer than the API server's default
/// request timeout (60s), after which it no longer processes the create.
pub const RECONCILE_LIMIT: Duration = Duration::from_secs(90);

/// How often the check looks again for a request whose create was never
/// confirmed and which it has not found yet.
const RECONCILE_EVERY: Duration = Duration::from_millis(250);

/// What the check knows of the request it created, so its cleanup deletes
/// that request and never another under the same name (PR #2732 review).
#[derive(Debug, Clone)]
struct Ours {
    /// The request's path.
    item: String,
    /// The `spec.podUID` the check generated for it: no other request
    /// carries it, so a request found under the name with it is the check's.
    pod_uid: String,
    /// The request's own UID, once the create's answer gave it or a lookup
    /// proved the request found under the name is the check's.
    uid: Option<String>,
    /// When the create was sent: [`RECONCILE_LIMIT`] runs from here.
    sent_at: Instant,
}

/// One request of [`delete_ours`], unanswered within [`DELETE_TIMEOUT`]
/// counted as unreachable: each request has its own bound, apart from how
/// long the reconciliation as a whole may look.
async fn bounded<T>(
    request: impl std::future::Future<Output = Result<T, KubeError>>,
) -> Result<T, KubeError> {
    tokio::time::timeout(DELETE_TIMEOUT, request)
        .await
        .unwrap_or_else(|_| {
            Err(KubeError::Unreachable(format!(
                "no answer within {}s",
                DELETE_TIMEOUT.as_secs()
            )))
        })
}

/// Delete the check's request and nothing else. Every delete carries the
/// request's UID as a precondition, so a delete retried after an earlier
/// one committed cannot delete a replacement under the same name (409, which
/// counts as gone). Without a UID — the create was never confirmed — the
/// request under the name is read first, and only one carrying the check's
/// `pod_uid` is deleted; while none is there, the create may still be
/// processing, so it looks again until [`RECONCILE_LIMIT`] has passed since
/// the create was sent, and then answers that its deletion is unconfirmed.
async fn delete_ours(kube: &KubeClient, ours: &Ours) -> Result<(), KubeError> {
    let uid = match &ours.uid {
        Some(uid) => uid.clone(),
        None => loop {
            match bounded(kube.get(&ours.item, "looking for the PodCertificateRequest")).await {
                Ok(found) if found["spec"]["podUID"].as_str() == Some(ours.pod_uid.as_str()) => {
                    match found["metadata"]["uid"].as_str() {
                        Some(uid) => break uid.to_string(),
                        None => {
                            return Err(KubeError::Api(
                                "the request found under its name carries no UID, so it was not deleted".into(),
                            ));
                        }
                    }
                }
                // Another request holds the name: the check's create could
                // not have stored one under it.
                Ok(_) => return Ok(()),
                Err(KubeError::NotFound(_)) => {
                    let now = Instant::now();
                    if now >= ours.sent_at + RECONCILE_LIMIT {
                        return Err(KubeError::Unreachable(format!(
                            "its create was never confirmed and it was not found within {}s of it, so whether it exists is unconfirmed",
                            RECONCILE_LIMIT.as_secs()
                        )));
                    }
                    tokio::time::sleep_until(
                        (now + RECONCILE_EVERY).min(ours.sent_at + RECONCILE_LIMIT),
                    )
                    .await;
                }
                Err(error) => return Err(error),
            }
        },
    };
    match bounded(kube.delete_if_uid(&ours.item, &uid, "deleting the PodCertificateRequest")).await
    {
        Ok(_) | Err(KubeError::NotFound(_)) | Err(KubeError::Conflict(_)) => Ok(()),
        Err(error) => Err(error),
    }
}

/// Deletes the check's request ([`delete_ours`]) when dropped before
/// [`Self::delete`] finished — the check was cancelled while it waited for
/// the signer, or while its own cleanup was still in flight — on a task of
/// its own ([`crate::agent_link::spawn_cleanup`]). Each of its requests is
/// bounded by [`DELETE_TIMEOUT`], and the whole of it by that past the
/// reconciliation a create that was never confirmed gets
/// ([`RECONCILE_LIMIT`] from the create). A link session waits for it,
/// within its own bound, before dropping its runtime
/// ([`crate::agent_link::settle_cleanups`]); a runtime dropped first aborts
/// it. A background cleanup that fails, runs out of time or is aborted is
/// logged with the request's name and how to delete it by hand, and so is
/// one still running when the daemon stops ([`warn_unfinished_deletes`]).
struct DeleteOnDrop {
    kube: Option<KubeClient>,
    ours: Ours,
    outstanding: OutstandingRequest,
}

impl DeleteOnDrop {
    /// Delete the request now, answering why it could not be. A request that
    /// is already gone counts as deleted. The guard stays armed until the
    /// cleanup has answered, so a cancellation while it is in flight still
    /// leaves the drop's cleanup to run; that one is conditioned on the same
    /// UID, so it cannot delete a replacement.
    async fn delete(mut self) -> Result<(), KubeError> {
        let kube = self.kube.clone().expect("delete runs once");
        let answer = delete_ours(&kube, &self.ours).await;
        self.kube = None;
        self.outstanding.set(None);
        answer
    }

    /// Forget the request: nothing was stored under its name.
    fn disarm(mut self) {
        self.kube = None;
        self.outstanding.set(None);
    }
}

impl Drop for DeleteOnDrop {
    fn drop(&mut self) {
        if let (Some(kube), Ok(handle)) = (self.kube.take(), tokio::runtime::Handle::try_current())
        {
            let ours = self.ours.clone();
            let outstanding = self.outstanding.clone();
            // A request whose create was confirmed is deleted by one request;
            // one whose create was not is looked for until
            // [`RECONCILE_LIMIT`] has passed since the create was sent, as
            // [`delete_ours`] does, with room for the delete after it.
            let until = match &ours.uid {
                Some(_) => Instant::now() + DELETE_TIMEOUT,
                None => (ours.sent_at + RECONCILE_LIMIT).max(Instant::now()) + DELETE_TIMEOUT,
            };
            let unfinished = BackgroundDelete::start(&ours.item);
            crate::agent_link::spawn_cleanup(&handle, async move {
                let deleted = tokio::time::timeout_at(until, delete_ours(&kube, &ours))
                    .await
                    .unwrap_or_else(|_| {
                        Err(KubeError::Unreachable(
                            "its deletion was not confirmed in time".into(),
                        ))
                    });
                match deleted {
                    Ok(()) => outstanding.set(None),
                    Err(error) => tracing::warn!(
                        request = unfinished.name.as_str(),
                        namespace = SYSTEM_NAMESPACE,
                        "the Substrate check's PodCertificateRequest could not be deleted in the background: {error}; {}",
                        manual_delete(&unfinished.name)
                    ),
                }
                unfinished.finished.set(true);
            });
        }
    }
}

/// How a person deletes the request `name` by hand.
fn manual_delete(name: &str) -> String {
    format!(
        "if `kubectl -n {SYSTEM_NAMESPACE} get podcertificaterequest {name}` finds it, delete it with `kubectl -n {SYSTEM_NAMESPACE} delete podcertificaterequest {name}`"
    )
}

/// The requests whose background delete ([`DeleteOnDrop`]) has not ended.
static BACKGROUND_DELETES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// One background delete, listed in [`BACKGROUND_DELETES`] while it runs.
/// Dropped before it finished (its runtime dropped first, which aborts it),
/// it says which request may be left and how to delete it.
struct BackgroundDelete {
    name: String,
    finished: std::cell::Cell<bool>,
}

impl BackgroundDelete {
    fn start(item: &str) -> Self {
        let name = item.rsplit('/').next().unwrap_or(item).to_string();
        BACKGROUND_DELETES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(name.clone());
        Self {
            name,
            finished: std::cell::Cell::new(false),
        }
    }
}

impl Drop for BackgroundDelete {
    fn drop(&mut self) {
        let mut running = BACKGROUND_DELETES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = running.iter().position(|n| *n == self.name) {
            running.swap_remove(i);
        }
        drop(running);
        if !self.finished.get() {
            tracing::warn!(
                request = self.name.as_str(),
                namespace = SYSTEM_NAMESPACE,
                "the Substrate check's PodCertificateRequest was still being deleted when its session ended; {}",
                manual_delete(&self.name)
            );
        }
    }
}

/// Name, in a warning each, the requests whose background delete is still
/// running: what a daemon stop calls when it stops waiting for its agents'
/// cleanups. It does not wait out a reconciliation (which can take up to
/// [`RECONCILE_LIMIT`]), so a request still being looked for or deleted then
/// is left for a person, and the warning says how. Returns how many.
pub fn warn_unfinished_deletes() -> usize {
    let running = BACKGROUND_DELETES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    for name in &running {
        tracing::warn!(
            request = name.as_str(),
            namespace = SYSTEM_NAMESPACE,
            "shutdown: the Substrate check's PodCertificateRequest is still being deleted and the deck is stopping; {}",
            manual_delete(name)
        );
    }
    running.len()
}

/// Request a router identity, giving the create and the signer `timeout` in
/// all, then delete the request, whatever the signer answered, within
/// [`DELETE_TIMEOUT`].
pub async fn request_router_identity(kube: &KubeClient, timeout: Duration) -> IdentityAttempt {
    request_router_identity_tracked(kube, timeout, &OutstandingRequest::default()).await
}

/// [`request_router_identity`], keeping the name of a request that may still
/// exist in `outstanding` while it does.
pub async fn request_router_identity_tracked(
    kube: &KubeClient,
    timeout: Duration,
    outstanding: &OutstandingRequest,
) -> IdentityAttempt {
    let mut created = None;
    let result = request_and_wait(kube, timeout, outstanding, &mut created).await;
    let not_deleted = match created {
        None => None,
        // A delete still unanswered at its bound drops the guard, whose
        // drop goes on deleting in the background.
        Some((name, guard)) => match tokio::time::timeout(DELETE_TIMEOUT, guard.delete()).await {
            Ok(answer) => answer.err().map(|error| NotDeleted { name, error }),
            Err(_) => Some(NotDeleted {
                name,
                error: KubeError::Unreachable(format!(
                    "its deletion was not confirmed within {}s; the deck goes on deleting it in the background",
                    DELETE_TIMEOUT.as_secs()
                )),
            }),
        },
    };
    IdentityAttempt {
        result,
        not_deleted,
    }
}

async fn request_and_wait(
    kube: &KubeClient,
    timeout: Duration,
    outstanding: &OutstandingRequest,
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
    let pod_uid = uuid_v4();
    let mut body = serde_json::json!({
        "apiVersion": format!("certificates.k8s.io/{version}"),
        "kind": "PodCertificateRequest",
        "metadata": {"namespace": SYSTEM_NAMESPACE},
        "spec": {
            "signerName": POD_IDENTITY_SIGNER,
            "podName": REQUESTER,
            "podUID": pod_uid.clone(),
            "serviceAccountName": ROUTER_CLIENT_SERVICE_ACCOUNT,
            "serviceAccountUID": uuid_v4(),
            "nodeName": REQUESTER,
            "nodeUID": uuid_v4(),
            "maxExpirationSeconds": 24 * 60 * 60,
            "stubPKCS10Request": stub,
        },
    });
    let name = request_name();
    let item = format!("{base}/{name}");
    body["metadata"]["name"] = serde_json::Value::String(name.clone());
    // Armed before the create is sent: should the reply be lost, or the
    // check be cancelled while it is in flight, the request may exist.
    let started = Instant::now();
    outstanding.set(Some(name.clone()));
    *created_request = Some((
        name.clone(),
        DeleteOnDrop {
            kube: Some(kube.clone()),
            ours: Ours {
                item: item.clone(),
                pod_uid,
                uid: None,
                sent_at: started,
            },
            outstanding: outstanding.clone(),
        },
    ));
    // One deadline for the create and the signer: a reply that arrives
    // after it is not waited for. The guard above stays armed whichever
    // future the deadline cancels.
    let deadline = started + timeout;
    let created = match tokio::time::timeout_at(
        deadline,
        kube.post(
            &base,
            &body,
            "creating a PodCertificateRequest in ate-system",
        ),
    )
    .await
    {
        Err(_) => return Err(IdentityError::TimedOut(timeout)),
        Ok(Ok(created)) => created,
        Ok(Err(e)) => {
            if create_refused(&e)
                && let Some((_, guard)) = created_request.take()
            {
                guard.disarm();
            }
            return Err(IdentityError::Kube(e));
        }
    };
    if created["metadata"]["name"].as_str() != Some(name.as_str()) {
        return Err(IdentityError::Local(format!(
            "the cluster answered the create of {name} with another request"
        )));
    }
    // The create is confirmed: its cleanup deletes this UID and no other.
    if let (Some(uid), Some((_, guard))) = (
        created["metadata"]["uid"].as_str(),
        created_request.as_mut(),
    ) {
        guard.ours.uid = Some(uid.to_string());
    }
    let chain_pem = wait_issued(kube, &item, deadline, timeout).await?;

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
    deadline: Instant,
    timeout: Duration,
) -> Result<String, IdentityError> {
    loop {
        let pcr = tokio::time::timeout_at(
            deadline,
            kube.get(item, "reading the PodCertificateRequest"),
        )
        .await
        .map_err(|_| IdentityError::TimedOut(timeout))?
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
        let now = Instant::now();
        if now >= deadline {
            return Err(IdentityError::TimedOut(timeout));
        }
        tokio::time::sleep_until((now + Duration::from_millis(500)).min(deadline)).await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::*;
    use crate::substrate::kube::{Credential, KubeconfigContext};

    /// How the fake API server answers one request: `Some((status, body))`,
    /// `Some((0, _))` to close the connection without answering (a reply
    /// lost after the request arrived), or `None` to hold the connection open
    /// without answering.
    type Answer = Option<(u16, serde_json::Value)>;

    /// A plain-HTTP stand-in for the Kubernetes API on a loopback port. It
    /// records each request's method, path and body, and answers each with
    /// `answer(method, path, nth, body)`, where `nth` counts earlier requests
    /// with the same method and path.
    struct FakeApi {
        requests: Arc<Mutex<Vec<(String, String)>>>,
        bodies: Arc<Mutex<Vec<String>>>,
        kube: KubeClient,
    }

    impl FakeApi {
        async fn start(
            answer: impl Fn(&str, &str, usize, &str) -> Answer + Send + Sync + 'static,
        ) -> Self {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let requests = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
            let bodies = Arc::new(Mutex::new(Vec::<String>::new()));
            let answer = Arc::new(answer);
            let seen = requests.clone();
            let seen_bodies = bodies.clone();
            tokio::spawn(async move {
                loop {
                    let Ok((mut conn, _)) = listener.accept().await else {
                        return;
                    };
                    let seen = seen.clone();
                    let seen_bodies = seen_bodies.clone();
                    let answer = answer.clone();
                    tokio::spawn(async move {
                        let mut buf = Vec::new();
                        let mut chunk = [0u8; 4096];
                        let head_end = loop {
                            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                break i + 4;
                            }
                            match conn.read(&mut chunk).await {
                                Ok(0) | Err(_) => return,
                                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                            }
                        };
                        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                        let mut words = head.split_whitespace();
                        let method = words.next().unwrap_or("").to_string();
                        let path = words.next().unwrap_or("").to_string();
                        let length = head
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                k.eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())?
                            })
                            .unwrap_or(0);
                        while buf.len() < head_end + length {
                            match conn.read(&mut chunk).await {
                                Ok(0) | Err(_) => return,
                                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                            }
                        }
                        let body_text =
                            String::from_utf8_lossy(&buf[head_end..head_end + length]).to_string();
                        seen_bodies.lock().unwrap().push(body_text.clone());
                        let nth = {
                            let mut seen = seen.lock().unwrap();
                            let nth = seen
                                .iter()
                                .filter(|(m, p)| *m == method && *p == path)
                                .count();
                            seen.push((method.clone(), path.clone()));
                            nth
                        };
                        let Some((status, body)) = answer(&method, &path, nth, &body_text) else {
                            std::future::pending::<()>().await;
                            return;
                        };
                        if status == 0 {
                            let _ = conn.shutdown().await;
                            return;
                        }
                        let body = body.to_string();
                        let reply = format!(
                            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = conn.write_all(reply.as_bytes()).await;
                        let _ = conn.shutdown().await;
                    });
                }
            });
            let kube = KubeClient::connect(&KubeconfigContext {
                context: "fake".into(),
                server: format!("http://{addr}"),
                ca_pem: None,
                credential: Credential::None,
            })
            .await
            .unwrap();
            Self {
                requests,
                bodies,
                kube,
            }
        }

        fn count(&self, method: &str, path: &str) -> usize {
            self.requests
                .lock()
                .unwrap()
                .iter()
                .filter(|(m, p)| m == method && p == path)
                .count()
        }

        /// Wait up to five seconds for `n` requests of `method` to `path`.
        async fn wait_for(&self, method: &str, path: &str, n: usize) -> bool {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if self.count(method, path) >= n {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            false
        }
    }

    const ITEM: &str =
        "/apis/certificates.k8s.io/v1/namespaces/ate-system/podcertificaterequests/r";

    fn guard(kube: &KubeClient) -> DeleteOnDrop {
        DeleteOnDrop {
            kube: Some(kube.clone()),
            ours: Ours {
                item: ITEM.into(),
                pod_uid: "pod-uid-of-the-check".into(),
                uid: Some("uid-of-the-check".into()),
                sent_at: Instant::now(),
            },
            outstanding: OutstandingRequest::default(),
        }
    }

    /// The UID a DELETE's precondition names, read from its body.
    fn precondition(body: &str) -> Option<String> {
        let sent: serde_json::Value = serde_json::from_str(body).ok()?;
        sent["preconditions"]["uid"].as_str().map(str::to_string)
    }

    fn status(code: u16, message: &str) -> Answer {
        Some((
            code,
            serde_json::json!({"kind": "Status", "message": message}),
        ))
    }

    /// A guard dropped on a link session's runtime deletes its request
    /// before that runtime is dropped: the session waits for the cleanup
    /// ([`crate::agent_link::settle_cleanups`]) instead of aborting it.
    #[test]
    fn a_dropped_guard_deletes_before_its_runtime_is_dropped() {
        let api_runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let api = api_runtime.block_on(FakeApi::start(|_, _, _, _| status(404, "not found")));
        let session = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        session.block_on(async { drop(guard(&api.kube)) });
        session.block_on(crate::agent_link::settle_cleanups(DELETE_TIMEOUT));
        drop(session);
        assert_eq!(api.count("DELETE", ITEM), 1);
    }

    /// A guard dropped while its create was never confirmed goes on
    /// looking for the request in the background past [`DELETE_TIMEOUT`]:
    /// one the API server stores only after that is still found, proved the
    /// check's and deleted by its UID, and the daemon's shutdown list no
    /// longer names it.
    #[test]
    fn a_request_stored_after_the_delete_timeout_is_still_reconciled() {
        // Its own name: `BACKGROUND_DELETES` is process-global, and other
        // tests' guards list `r` there.
        const NAME: &str = "stored-late-r";
        const LATE_ITEM: &str = "/apis/certificates.k8s.io/v1/namespaces/ate-system/podcertificaterequests/stored-late-r";
        let listed = || BACKGROUND_DELETES.lock().unwrap().iter().any(|n| n == NAME);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let dropped = std::time::Instant::now();
        let stored_after = DELETE_TIMEOUT + Duration::from_secs(1);
        let api = runtime.block_on(FakeApi::start(move |method, _, _, _| match method {
            "GET" if dropped.elapsed() >= stored_after => Some((
                200,
                serde_json::json!({
                    "metadata": {"name": NAME, "uid": "stored-late"},
                    "spec": {"podUID": "pod-uid-of-the-check"},
                }),
            )),
            "GET" => status(404, "not found"),
            "DELETE" => status(200, "deleted"),
            _ => status(404, "not found"),
        }));
        runtime.block_on(async {
            let mut late = guard(&api.kube);
            late.ours.item = LATE_ITEM.into();
            late.ours.uid = None;
            drop(late);
        });
        assert!(listed());
        let deadline = std::time::Instant::now() + stored_after + Duration::from_secs(10);
        while api.count("DELETE", LATE_ITEM) == 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "the late request was never deleted"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(dropped.elapsed() >= stored_after);
        let bodies = api.bodies.lock().unwrap().clone();
        assert!(
            bodies
                .iter()
                .any(|b| precondition(b).as_deref() == Some("stored-late")),
            "{bodies:?}"
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while listed() {
            assert!(
                std::time::Instant::now() < deadline,
                "the shutdown list still names the reconciled request"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A request that is already gone when the check deletes it counts as
    /// deleted, so the check does not ask the user to delete it by hand.
    #[tokio::test]
    async fn a_request_already_gone_counts_as_deleted() {
        let api = FakeApi::start(|_, _, _, _| status(404, "not found")).await;
        assert_eq!(guard(&api.kube).delete().await, Ok(()));
        assert_eq!(api.count("DELETE", ITEM), 1);
    }

    /// A DELETE that the cluster refuses is reported, and the guard does not
    /// try again behind the report's back.
    #[tokio::test]
    async fn a_refused_delete_is_reported() {
        let api = FakeApi::start(|_, _, _, _| status(403, "forbidden")).await;
        let answer = guard(&api.kube).delete().await;
        assert!(matches!(answer, Err(KubeError::Forbidden(_))), "{answer:?}");
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(api.count("DELETE", ITEM), 1);
    }

    /// Cancelling the check while its own DELETE is in flight still deletes
    /// the request: the guard stays armed until the DELETE answers, so its
    /// drop sends another.
    #[tokio::test]
    async fn cancelling_during_the_delete_still_deletes_the_request() {
        let api = FakeApi::start(|method, _, nth, _| match (method, nth) {
            ("DELETE", 0) => None,
            _ => status(200, "deleted"),
        })
        .await;
        let pending = tokio::spawn(guard(&api.kube).delete());
        assert!(
            api.wait_for("DELETE", ITEM, 1).await,
            "the first DELETE never arrived"
        );
        pending.abort();
        let _ = pending.await;
        assert!(
            api.wait_for("DELETE", ITEM, 2).await,
            "cancelling during the DELETE left the request behind"
        );
    }

    const BASE: &str = "/apis/certificates.k8s.io/v1/namespaces/ate-system/podcertificaterequests";

    /// The API's answer to discovery: it serves `podcertificaterequests`.
    fn discovery() -> Answer {
        Some((
            200,
            serde_json::json!({"resources": [{"name": "podcertificaterequests"}]}),
        ))
    }

    /// The created request, echoing the name the create body chose, with the
    /// UID the API server gave it.
    fn created(body: &str) -> Answer {
        Some((201, stored(body)))
    }

    /// The request the create body asked for, as the API server stores it:
    /// its name, its spec, and a UID of its own.
    fn stored(body: &str) -> serde_json::Value {
        let sent: serde_json::Value = serde_json::from_str(body).unwrap();
        let mut metadata = sent["metadata"].clone();
        metadata["uid"] =
            serde_json::json!(format!("uid-{}", sent["spec"]["podUID"].as_str().unwrap()));
        serde_json::json!({"metadata": metadata, "spec": sent["spec"].clone()})
    }

    /// What a fake API stored from the check's create, for a lookup after a
    /// create whose answer was lost.
    #[derive(Clone, Default)]
    struct Store(Arc<Mutex<Option<serde_json::Value>>>);

    impl Store {
        fn keep(&self, body: &str) {
            *self.0.lock().unwrap() = Some(stored(body));
        }

        fn found(&self) -> Answer {
            match self.0.lock().unwrap().clone() {
                Some(request) => Some((200, request)),
                None => status(404, "not found"),
            }
        }

        fn uid(&self) -> Option<String> {
            self.0
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|r| r["metadata"]["uid"].as_str().map(str::to_string))
        }
    }

    /// The name the check chose in its create, read from the body it sent.
    fn posted_name(api: &FakeApi) -> String {
        let bodies = api.bodies.lock().unwrap();
        let body = bodies
            .iter()
            .find(|b| b.contains("PodCertificateRequest"))
            .expect("a create was sent");
        let sent: serde_json::Value = serde_json::from_str(body).unwrap();
        sent["metadata"]["name"].as_str().unwrap().to_string()
    }

    #[test]
    fn a_request_name_is_the_requester_and_sixteen_hex_digits() {
        let name = request_name();
        let suffix = name.strip_prefix("dot-agent-deck-").expect("the prefix");
        assert_eq!(suffix.len(), 16, "{name}");
        assert!(
            suffix
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        assert_ne!(request_name(), name);
    }

    /// Through the whole request path: the signer denies the request, the
    /// cluster refuses to delete it, and the report names the request and
    /// how to delete it by hand.
    #[tokio::test]
    async fn a_refused_delete_after_a_denial_reaches_the_report() {
        let api = FakeApi::start(move |method, path, _, body| match (method, path) {
            ("GET", "/apis/certificates.k8s.io/v1") => discovery(),
            ("POST", p) if p == BASE => created(body),
            ("GET", p) if p.starts_with(BASE) => Some((
                200,
                serde_json::json!({"status": {"conditions": [{
                    "type": "Denied", "status": "True",
                    "reason": "Policy", "message": "not allowed"
                }]}}),
            )),
            ("DELETE", _) => status(403, "cannot delete"),
            _ => status(404, "not found"),
        })
        .await;
        let attempt = request_router_identity(&api.kube, Duration::from_secs(5)).await;
        assert!(
            matches!(attempt.result, Err(IdentityError::Refused(_))),
            "{:?}",
            attempt.result
        );
        let name = posted_name(&api);
        let left = attempt
            .not_deleted
            .as_ref()
            .expect("the delete was refused");
        assert_eq!(left.name, name);
        assert!(matches!(left.error, KubeError::Forbidden(_)), "{left:?}");
        assert_eq!(api.count("DELETE", &format!("{BASE}/{name}")), 1);

        let (piece, identity) = crate::substrate::check::identity_report(attempt);
        assert!(identity.is_none());
        let remedy = piece.remedy.clone().unwrap_or_default();
        assert!(
            piece.message.contains(&name) && piece.message.contains("could not be deleted"),
            "{piece:?}"
        );
        assert!(
            remedy.contains(&format!(
                "kubectl -n ate-system delete podcertificaterequest {name}"
            )),
            "{remedy}"
        );
    }

    /// The API stores the request and the create's reply is lost: the check
    /// still deletes it, by the name it chose before sending.
    #[tokio::test]
    async fn a_lost_create_reply_still_deletes_the_request_by_its_chosen_name() {
        let store = Store::default();
        let api = FakeApi::start({
            let store = store.clone();
            move |method, path, _, body| match (method, path) {
                ("GET", "/apis/certificates.k8s.io/v1") => discovery(),
                ("POST", p) if p == BASE => {
                    store.keep(body);
                    Some((0, serde_json::Value::Null))
                }
                ("GET", p) if p.starts_with(BASE) => store.found(),
                ("DELETE", p) if p.starts_with(BASE) => status(200, "deleted"),
                _ => status(404, "not found"),
            }
        })
        .await;
        let attempt = request_router_identity(&api.kube, Duration::from_secs(5)).await;
        assert!(
            matches!(
                attempt.result,
                Err(IdentityError::Kube(KubeError::Unreachable(_)))
            ),
            "{:?}",
            attempt.result
        );
        assert!(attempt.not_deleted.is_none(), "{:?}", attempt.not_deleted);
        let name = posted_name(&api);
        assert!(name.starts_with("dot-agent-deck-"), "{name}");
        assert_eq!(api.count("DELETE", &format!("{BASE}/{name}")), 1);
        // It deleted the request it proved its own, by that request's UID.
        let bodies = api.bodies.lock().unwrap().clone();
        assert!(
            bodies.iter().any(|b| precondition(b) == store.uid()),
            "{bodies:?}"
        );
    }

    /// A lost reply whose cleanup is refused names the request and the
    /// command that deletes it.
    #[tokio::test]
    async fn a_lost_create_reply_whose_delete_is_refused_names_the_request() {
        let store = Store::default();
        let api = FakeApi::start({
            let store = store.clone();
            move |method, path, _, body| match (method, path) {
                ("GET", "/apis/certificates.k8s.io/v1") => discovery(),
                ("POST", p) if p == BASE => {
                    store.keep(body);
                    status(504, "the create timed out")
                }
                ("GET", p) if p.starts_with(BASE) => store.found(),
                ("DELETE", _) => status(403, "cannot delete"),
                _ => status(404, "not found"),
            }
        })
        .await;
        let attempt = request_router_identity(&api.kube, Duration::from_secs(5)).await;
        let name = posted_name(&api);
        assert_eq!(
            attempt.not_deleted.as_ref().map(|left| left.name.as_str()),
            Some(name.as_str())
        );
        let (piece, _) = crate::substrate::check::identity_report(attempt);
        assert!(
            piece.remedy.unwrap_or_default().contains(&format!(
                "kubectl -n ate-system delete podcertificaterequest {name}"
            )),
            "{}",
            piece.message
        );
    }

    /// A create the API refused stored nothing: no DELETE is sent and
    /// nothing is reported left behind.
    #[tokio::test]
    async fn a_refused_create_deletes_nothing() {
        let api = FakeApi::start(move |method, path, _, _| match (method, path) {
            ("GET", "/apis/certificates.k8s.io/v1") => discovery(),
            ("POST", p) if p == BASE => status(403, "forbidden"),
            _ => status(200, "ok"),
        })
        .await;
        let attempt = request_router_identity(&api.kube, Duration::from_secs(5)).await;
        assert!(
            matches!(
                attempt.result,
                Err(IdentityError::Kube(KubeError::Forbidden(_)))
            ),
            "{:?}",
            attempt.result
        );
        assert!(attempt.not_deleted.is_none());
        tokio::time::sleep(Duration::from_millis(200)).await;
        let deletes = api
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == "DELETE")
            .count();
        assert_eq!(deletes, 0);
    }

    fn deletes(api: &FakeApi) -> usize {
        api.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == "DELETE")
            .count()
    }

    /// A create refused with 409 AlreadyExists stored nothing of the
    /// check's: the object under that name is someone else's, so no DELETE
    /// is sent and nothing is reported left behind.
    #[tokio::test]
    async fn a_create_conflict_deletes_nothing() {
        let api = FakeApi::start(move |method, path, _, _| match (method, path) {
            ("GET", "/apis/certificates.k8s.io/v1") => discovery(),
            ("POST", p) if p == BASE => Some((
                409,
                serde_json::json!({"kind": "Status", "reason": "AlreadyExists", "message": "already exists"}),
            )),
            _ => status(200, "ok"),
        })
        .await;
        let outstanding = OutstandingRequest::default();
        let attempt =
            request_router_identity_tracked(&api.kube, Duration::from_secs(5), &outstanding).await;
        assert!(
            matches!(
                attempt.result,
                Err(IdentityError::Kube(KubeError::Conflict(_)))
            ),
            "{:?}",
            attempt.result
        );
        assert!(attempt.not_deleted.is_none());
        assert_eq!(outstanding.name(), None);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(deletes(&api), 0);
    }

    /// The signer's answer arrives after the deadline (the GET is still
    /// unanswered when it passes): the check times out at the deadline, not
    /// at the HTTP client's own timeout, and still deletes its request.
    #[tokio::test]
    async fn an_answer_after_the_deadline_times_out_at_the_deadline() {
        let api = FakeApi::start(move |method, path, _, body| match (method, path) {
            ("GET", "/apis/certificates.k8s.io/v1") => discovery(),
            ("POST", p) if p == BASE => created(body),
            ("GET", p) if p.starts_with(BASE) => None,
            ("DELETE", p) if p.starts_with(BASE) => status(200, "deleted"),
            _ => status(404, "not found"),
        })
        .await;
        let outstanding = OutstandingRequest::default();
        let started = Instant::now();
        let attempt =
            request_router_identity_tracked(&api.kube, Duration::from_secs(1), &outstanding).await;
        assert!(
            matches!(attempt.result, Err(IdentityError::TimedOut(_))),
            "{:?}",
            attempt.result
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the check overran its 1s deadline: {:?}",
            started.elapsed()
        );
        let name = posted_name(&api);
        assert_eq!(api.count("DELETE", &format!("{BASE}/{name}")), 1);
        assert!(attempt.not_deleted.is_none(), "{:?}", attempt.not_deleted);
        assert_eq!(outstanding.name(), None);
    }

    /// The create itself is unanswered past the deadline: the check times
    /// out at the deadline and deletes the name it chose, which the create
    /// may have stored.
    #[tokio::test]
    async fn a_create_unanswered_past_the_deadline_still_deletes_the_request() {
        let store = Store::default();
        let api = FakeApi::start({
            let store = store.clone();
            move |method, path, _, body| match (method, path) {
                ("GET", "/apis/certificates.k8s.io/v1") => discovery(),
                ("POST", p) if p == BASE => {
                    store.keep(body);
                    None
                }
                ("GET", p) if p.starts_with(BASE) => store.found(),
                ("DELETE", p) if p.starts_with(BASE) => status(200, "deleted"),
                _ => status(404, "not found"),
            }
        })
        .await;
        let started = Instant::now();
        let attempt = request_router_identity(&api.kube, Duration::from_secs(1)).await;
        assert!(
            matches!(attempt.result, Err(IdentityError::TimedOut(_))),
            "{:?}",
            attempt.result
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        let name = posted_name(&api);
        assert_eq!(api.count("DELETE", &format!("{BASE}/{name}")), 1);
    }

    /// Scenario: Cancel an identity request once the fake API receives its
    /// signer read. Its name stays available until its guard deletes the
    /// request in the background, which clears the outstanding record.
    #[tokio::test]
    async fn a_cancelled_attempt_names_its_outstanding_request() {
        let api = FakeApi::start(move |method, path, _, body| match (method, path) {
            ("GET", "/apis/certificates.k8s.io/v1") => discovery(),
            ("POST", p) if p == BASE => created(body),
            ("GET", p) if p.starts_with(BASE) => None,
            ("DELETE", p) if p.starts_with(BASE) => status(200, "deleted"),
            _ => status(404, "not found"),
        })
        .await;
        let outstanding = OutstandingRequest::default();
        let (name, item) = {
            let attempt =
                request_router_identity_tracked(&api.kube, Duration::from_secs(30), &outstanding);
            tokio::pin!(attempt);
            tokio::select! {
                result = &mut attempt => panic!("the attempt finished before it was cancelled: {result:?}"),
                request = async {
                    assert!(api.wait_for("POST", BASE, 1).await, "no identity create");
                    let name = posted_name(&api);
                    let item = format!("{BASE}/{name}");
                    assert!(api.wait_for("GET", &item, 1).await, "no pending signer read");
                    (name, item)
                } => request,
            }
            // Dropping the pinned attempt cancels the pending signer read.
        };
        assert_eq!(outstanding.name().as_deref(), Some(name.as_str()));
        assert!(
            api.wait_for("DELETE", &item, 1).await,
            "no background delete"
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while outstanding.name().is_some() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(outstanding.name(), None);
    }

    /// The create's answer is lost and the API server stores the request
    /// only after the check's first lookups found nothing, as a create still
    /// being processed does: the check keeps looking, finds it, proves it
    /// its own and deletes it by its UID (PR #2732 review).
    #[tokio::test]
    async fn a_request_stored_after_the_first_lookup_is_still_deleted() {
        let store = Store::default();
        let late = Store::default();
        let api = FakeApi::start({
            let (store, late) = (store.clone(), late.clone());
            move |method, path, nth, body| match (method, path) {
                ("GET", "/apis/certificates.k8s.io/v1") => discovery(),
                ("POST", p) if p == BASE => {
                    late.keep(body);
                    None
                }
                ("GET", p) if p.starts_with(BASE) => {
                    // The signer is never asked: the create never answered.
                    if nth >= 2 {
                        *store.0.lock().unwrap() = late.0.lock().unwrap().clone();
                    }
                    store.found()
                }
                ("DELETE", p) if p.starts_with(BASE) => status(200, "deleted"),
                _ => status(404, "not found"),
            }
        })
        .await;
        let outstanding = OutstandingRequest::default();
        let attempt =
            request_router_identity_tracked(&api.kube, Duration::from_millis(500), &outstanding)
                .await;
        assert!(
            matches!(attempt.result, Err(IdentityError::TimedOut(_))),
            "{:?}",
            attempt.result
        );
        let name = posted_name(&api);
        let item = format!("{BASE}/{name}");
        assert!(api.count("GET", &item) >= 3, "it looked again");
        assert_eq!(api.count("DELETE", &item), 1);
        assert!(attempt.not_deleted.is_none(), "{:?}", attempt.not_deleted);
        let bodies = api.bodies.lock().unwrap().clone();
        assert!(
            bodies
                .iter()
                .any(|b| precondition(b) == store.uid() && store.uid().is_some()),
            "{bodies:?}"
        );
        assert_eq!(outstanding.name(), None);
    }

    /// A request never found under the name, while its create was never
    /// confirmed, is not assumed gone: past [`RECONCILE_LIMIT`] the cleanup
    /// answers that it is unconfirmed, so the report keeps its name and how
    /// to delete it, and nothing is deleted (PR #2732 review).
    #[tokio::test]
    async fn a_request_never_found_after_an_unconfirmed_create_is_reported() {
        let api = FakeApi::start(|_, _, _, _| status(404, "not found")).await;
        let ours = Ours {
            item: ITEM.into(),
            pod_uid: "pod-uid-of-the-check".into(),
            uid: None,
            sent_at: Instant::now()
                .checked_sub(RECONCILE_LIMIT - Duration::from_millis(600))
                .unwrap(),
        };
        let answer = delete_ours(&api.kube, &ours).await;
        assert!(
            matches!(&answer, Err(KubeError::Unreachable(why)) if why.contains("unconfirmed")),
            "{answer:?}"
        );
        assert!(api.count("GET", ITEM) >= 2, "it looked again");
        assert_eq!(deletes(&api), 0);
    }

    /// A first delete that committed without answering, then a replacement
    /// stored under the same name: the retried delete carries the original
    /// UID, the API refuses it (409), and the replacement stays (PR #2732
    /// review).
    #[tokio::test]
    async fn a_retried_delete_leaves_a_replacement_alone() {
        let replaced = Arc::new(Mutex::new(false));
        let api = FakeApi::start({
            let replaced = replaced.clone();
            move |method, _, nth, body| match (method, nth) {
                // The first delete commits; its answer never arrives.
                ("DELETE", 0) => None,
                ("DELETE", _) => {
                    *replaced.lock().unwrap() = true;
                    if precondition(body).as_deref() == Some("uid-of-the-replacement") {
                        status(200, "deleted")
                    } else {
                        status(409, "Precondition failed: UID in precondition: uid-of-the-check, UID in object meta: uid-of-the-replacement")
                    }
                }
                _ => status(404, "not found"),
            }
        })
        .await;
        let pending = tokio::spawn(guard(&api.kube).delete());
        assert!(
            api.wait_for("DELETE", ITEM, 1).await,
            "the first DELETE never arrived"
        );
        pending.abort();
        let _ = pending.await;
        assert!(
            api.wait_for("DELETE", ITEM, 2).await,
            "the background delete never ran"
        );
        assert!(*replaced.lock().unwrap());
        let bodies = api.bodies.lock().unwrap().clone();
        assert!(
            bodies
                .iter()
                .filter(|b| precondition(b).is_some())
                .all(|b| precondition(b).as_deref() == Some("uid-of-the-check")),
            "every delete named the check's own UID: {bodies:?}"
        );
        // The 409 counts as gone: nothing is reported left behind.
        assert_eq!(
            delete_ours(&api.kube, &guard(&api.kube).ours.clone()).await,
            Ok(())
        );
    }

    /// After a create whose answer was lost, the request under the name is
    /// someone else's (another `podUID`): the check's create stored nothing,
    /// so nothing is deleted (PR #2732 review).
    #[tokio::test]
    async fn a_request_of_someone_else_under_the_name_is_not_deleted() {
        let api = FakeApi::start(|method, _, _, _| match method {
            "GET" => Some((
                200,
                serde_json::json!({"metadata": {"uid": "theirs"}, "spec": {"podUID": "another-pod"}}),
            )),
            _ => status(200, "deleted"),
        })
        .await;
        let ours = Ours {
            item: ITEM.into(),
            pod_uid: "pod-uid-of-the-check".into(),
            uid: None,
            sent_at: Instant::now(),
        };
        assert_eq!(delete_ours(&api.kube, &ours).await, Ok(()));
        assert_eq!(deletes(&api), 0);
    }
}
