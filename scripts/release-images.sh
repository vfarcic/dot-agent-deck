#!/usr/bin/env bash
# The two images and the Helm chart of a release (PRD #2662): what release.yml's
# `images` job publishes, what release-images-check.yml rehearses against a
# registry of its own, and what scripts/release-publish-gate.sh reads back.
#
# The images come from images/Dockerfile, like `cargo xtask images` builds them,
# with one difference: its `build` stage, which compiles the deck, is replaced
# by a directory holding the release's own binary, so nothing is compiled twice.
#
# Usage: scripts/release-images.sh refs <version>
#          print what the version is published as, `<name>=<repository>:<tag>`
#        scripts/release-images.sh published <version>
#          print `true` when GitHub shows the release to everybody (it is no
#          longer a draft), else `false`
#        scripts/release-images.sh push <version> <binaries> <out>
#          build both images for amd64 and arm64 from
#          <binaries>/dot-agent-deck-linux-{amd64,arm64}, package the chart with
#          their digests, push all three, and write into <out> their digests
#          (subjects.txt, as `sha256sum` writes it), each architecture's
#          (platforms.txt) and the chart (chart/)
#        scripts/release-images.sh sbom <version> <out>
#          write an SPDX SBOM for each image of each architecture and the chart
#        scripts/release-images.sh sign <version> <out>
#          sign each of the three and attach its SBOM, with cosign keyless
#        scripts/release-images.sh check <version>
#          read all three as somebody with no account does, render the chart and
#          refuse unless it installs exactly these images; print
#          `<repository>:<tag> <digest>` for each
#
# Env: RELEASE_REGISTRY (default ghcr.io/vfarcic; localhost:<port> for a
#      rehearsal), HELM (default: the pinned one scripts/substrate-kind.sh
#      fetches), RETRY_DELAY (seconds before the first retry, default 10),
#      GH_TOKEN and GITHUB_REPOSITORY for `published`.
#
# Exit 0 done, 1 failed or refused, 2 usage.

set -euo pipefail
export LC_ALL=C

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REGISTRY="${RELEASE_REGISTRY:-ghcr.io/vfarcic}"
DECK="$REGISTRY/dot-agent-deck/deck"
AGENT="$REGISTRY/dot-agent-deck/agent"
CHART="$REGISTRY/charts/dot-agent-deck"
ARCHES="amd64 arm64"
# BuildKit runs the arm64 steps with the emulator in its own image, so the
# machine needs none registered. renovate.json has the manager that moves it.
BUILDKIT_IMAGE=moby/buildkit:v0.30.0@sha256:0168606be2315b7c807a03b3d8aa79beefdb31c98740cebdffdfeebf31190c9f
# What writes the SBOMs, run from its own image, so nothing is installed.
SYFT_IMAGE=ghcr.io/anchore/syft:v1.57.2@sha256:e97e20b6e6d1699c60296b66ab337941724f9bd06ac279d893eda89601fc4b2a

die() {
  echo "release-images: $*" >&2
  exit 1
}

usage() {
  echo "usage: release-images.sh refs|published|check <version> | push <version> <binaries> <out> | sbom|sign <version> <out>" >&2
  exit 2
}

# A registry on this machine speaks plain HTTP.
is_local() { [[ "$REGISTRY" == localhost:* ]]; }
scheme() { if is_local; then echo http; else echo https; fi; }

helm_program() {
  if [ -n "${HELM:-}" ]; then echo "$HELM"; else "$ROOT/scripts/substrate-kind.sh" helm; fi
}

# Up to five tries, waiting twice as long after each: a signing service or a
# registry that is briefly away must not fail a release, and one that is down
# must not hang it.
retry() {
  local delay="${RETRY_DELAY:-10}" try
  for try in 1 2 3 4 5; do
    if timeout 300 "$@"; then return 0; fi
    [ "$try" -lt 5 ] || break
    echo "release-images: try $try of 5 failed: $1 ${2:-}; again in ${delay}s" >&2
    sleep "$delay"
    delay=$((delay * 2))
  done
  return 1
}

# The digest <repository>:<tag> names, read with no credential. For ghcr.io that
# is a token anybody may ask for, which it refuses for a private package.
public_digest() {
  local repo="${1#*/}" tag="$2" host="${1%%/*}" token auth=()
  if ! is_local; then
    token="$(curl -fsS --retry 3 --max-time 60 "https://$host/token?service=$host&scope=repository:$repo:pull" | jq -r '.token // empty')" || return 1
    [ -n "$token" ] || return 1
    auth=(-H "Authorization: Bearer $token")
  fi
  curl -fsSI --retry 3 --max-time 60 ${auth[@]+"${auth[@]}"} \
    -H 'Accept: application/vnd.oci.image.index.v1+json' \
    -H 'Accept: application/vnd.docker.distribution.manifest.list.v2+json' \
    -H 'Accept: application/vnd.oci.image.manifest.v1+json' \
    "$(scheme)://$host/v2/$repo/manifests/$tag" \
    | tr -d '\r' | sed -nE 's/^[Dd]ocker-[Cc]ontent-[Dd]igest: (sha256:[0-9a-f]{64})$/\1/p'
}

digest_in() {
  awk -v n="$2" '$2 == n { print "sha256:" $1 }' "$1/subjects.txt"
}

cmd_published() {
  local answer
  if answer="$(gh api "repos/${GITHUB_REPOSITORY:-vfarcic/dot-agent-deck}/releases/tags/v$1" --jq .draft 2>&1)"; then
    # GitHub does not answer this lookup with a draft; a draft here is a change
    # in GitHub, and still not published.
    if [ "$answer" = false ]; then echo true; else echo false; fi
  elif [[ "$answer" == *"HTTP 404"* ]]; then
    echo false
  else
    die "could not ask GitHub whether v$1 is published: $answer"
  fi
}

cmd_push() {
  local binaries="$1" out="$2" arch target repo work helm digest said plain=()
  for arch in $ARCHES; do
    [ -f "$binaries/dot-agent-deck-linux-$arch" ] || die "no $binaries/dot-agent-deck-linux-$arch"
  done
  helm="$(helm_program)"
  mkdir -p "$out"
  work="$(cd "$out" && pwd)/work"
  rm -rf "$work" "$out/chart"
  mkdir -p "$work/empty"
  : >"$out/subjects.txt"
  : >"$out/platforms.txt"

  BUILDER="dad-release-images-$$"
  trap 'docker buildx rm "$BUILDER" >/dev/null 2>&1 || true' EXIT
  docker buildx create --name "$BUILDER" --driver docker-container \
    --driver-opt "image=$BUILDKIT_IMAGE,network=host" >/dev/null

  for arch in $ARCHES; do
    install -D -m 0755 "$binaries/dot-agent-deck-linux-$arch" "$work/$arch/usr/local/bin/dot-agent-deck"
  done
  for target in deck agent; do
    if [ "$target" = deck ]; then repo="$DECK"; else repo="$AGENT"; fi
    local sources=()
    # Pushed without a tag first: nothing can be asked for by version until
    # both architectures of it are there and have started.
    for arch in $ARCHES; do
      echo "building $target for $arch"
      docker buildx build --builder "$BUILDER" --platform "linux/$arch" --progress plain \
        --target "$target" --build-context "build=$work/$arch" \
        --label "org.opencontainers.image.source=https://github.com/vfarcic/dot-agent-deck" \
        --label "org.opencontainers.image.version=$VERSION" \
        --provenance=false --output "type=image,name=$repo,push-by-digest=true,push=true" \
        --metadata-file "$work/$target-$arch.json" -f "$ROOT/images/Dockerfile" "$work/empty"
      digest="$(jq -r '."containerimage.digest"' "$work/$target-$arch.json")"
      echo "$target $arch $repo@$digest" >>"$out/platforms.txt"
      sources+=("$repo@$digest")
    done
    said="$(docker run --rm --platform linux/amd64 --entrypoint /usr/local/bin/dot-agent-deck "${sources[0]}" --version)"
    [ "$said" = "dot-agent-deck $VERSION" ] || die "the $target image's deck says '$said', not version $VERSION"
    docker buildx imagetools create --builder "$BUILDER" -t "$repo:$VERSION" \
      --metadata-file "$work/$target.json" "${sources[@]}"
    digest="$(jq -r '."containerimage.descriptor".digest' "$work/$target.json")"
    [[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]] || die "pushed $repo:$VERSION but could not read its digest"
    echo "${digest#sha256:}  $repo" >>"$out/subjects.txt"
  done

  cp -R "$ROOT/charts/dot-agent-deck" "$out/chart"
  for target in deck agent; do
    if [ "$target" = deck ]; then repo="$DECK"; else repo="$AGENT"; fi
    [ "$(grep -c "^  $target: \"\"\$" "$out/chart/values.yaml")" = 1 ] \
      || die "charts/dot-agent-deck/values.yaml has no single empty images.$target to fill"
    sed -i "s|^  $target: \"\"\$|  $target: $repo@$(digest_in "$out" "$repo")|" "$out/chart/values.yaml"
  done
  "$helm" package "$out/chart" --version "$VERSION" --app-version "$VERSION" --destination "$work"
  if is_local; then plain=(--plain-http); fi
  "$helm" push "$work/dot-agent-deck-$VERSION.tgz" "oci://$REGISTRY/charts" ${plain[@]+"${plain[@]}"} 2>&1 | tee "$work/push.log"
  digest="$(sed -nE 's/^Digest: (sha256:[0-9a-f]{64})$/\1/p' "$work/push.log")"
  [ -n "$digest" ] || die "pushed the chart but could not read its digest"
  echo "${digest#sha256:}  $CHART" >>"$out/subjects.txt"
  cat "$out/subjects.txt"
}

cmd_sbom() {
  local out="$1" target arch ref login=()
  # A package may still be private: Syft reads it as this machine is signed in.
  if ! is_local; then
    login=(-v "${DOCKER_CONFIG:-$HOME/.docker}/config.json:/login/config.json:ro" -e DOCKER_CONFIG=/login)
  fi
  # The packages, without an entry for each of their files: that is most of the
  # size, and what is signed is uploaded whole to a public log.
  while read -r target arch ref; do
    docker run --rm --network host ${login[@]+"${login[@]}"} \
      -e SYFT_REGISTRY_INSECURE_USE_HTTP="$(is_local && echo true || echo false)" \
      "$SYFT_IMAGE" scan "registry:$ref" --platform "linux/$arch" -o spdx-json -q </dev/null \
      | jq -c '[.files[]?.SPDXID] as $f | (INDEX($f[]; .)) as $gone | del(.files)
          | .relationships |= map(select(($gone[.spdxElementId] // $gone[.relatedSpdxElement]) == null))' \
        >"$out/$target-$arch.spdx.json"
  done <"$out/platforms.txt"
  # The chart holds no package of its own. What it brings into a cluster is
  # the two images, so that is what its SBOM lists.
  jq -n --arg v "$VERSION" --arg now "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
    --arg chart "$CHART" --arg cd "$(digest_in "$out" "$CHART")" \
    --arg deck "$DECK" --arg dd "$(digest_in "$out" "$DECK")" \
    --arg agent "$AGENT" --arg ad "$(digest_in "$out" "$AGENT")" '
    def pkg($id; $name; $digest): {
      SPDXID: $id, name: $name, versionInfo: $v, downloadLocation: "NOASSERTION", filesAnalyzed: false,
      checksums: [{algorithm: "SHA256", checksumValue: ($digest | ltrimstr("sha256:"))}],
      externalRefs: [{referenceCategory: "PACKAGE-MANAGER", referenceType: "purl",
        referenceLocator: "pkg:oci/\($name | split("/") | last)@\($digest | @uri)?repository_url=\($name)&tag=\($v)"}]};
    { spdxVersion: "SPDX-2.3", dataLicense: "CC0-1.0", SPDXID: "SPDXRef-DOCUMENT", name: "\($chart):\($v)",
      documentNamespace: "https://\($chart)@\($cd)",
      creationInfo: {created: $now, creators: ["Tool: scripts/release-images.sh"]},
      packages: [pkg("SPDXRef-chart"; $chart; $cd), pkg("SPDXRef-deck"; $deck; $dd), pkg("SPDXRef-agent"; $agent; $ad)],
      relationships: [
        {spdxElementId: "SPDXRef-DOCUMENT", relationshipType: "DESCRIBES", relatedSpdxElement: "SPDXRef-chart"},
        {spdxElementId: "SPDXRef-chart", relationshipType: "DEPENDS_ON", relatedSpdxElement: "SPDXRef-deck"},
        {spdxElementId: "SPDXRef-chart", relationshipType: "DEPENDS_ON", relatedSpdxElement: "SPDXRef-agent"}]}' \
    >"$out/chart.spdx.json"
}

cmd_sign() {
  local out="$1" repo target arch ref
  for repo in "$DECK" "$AGENT" "$CHART"; do
    # --recursive signs each architecture of an image too.
    retry cosign sign --yes --recursive "$repo@$(digest_in "$out" "$repo")" || die "could not sign $repo"
  done
  while read -r target arch ref; do
    retry cosign attest --yes --type spdxjson --predicate "$out/$target-$arch.spdx.json" "$ref" \
      || die "could not attach the SBOM of $target for $arch"
  done <"$out/platforms.txt"
  retry cosign attest --yes --type spdxjson --predicate "$out/chart.spdx.json" "$CHART@$(digest_in "$out" "$CHART")" \
    || die "could not attach the chart's SBOM"
}

cmd_check() {
  local repo digest helm rendered plain=() lines=""
  for repo in "$DECK" "$AGENT" "$CHART"; do
    digest="$(public_digest "$repo" "$VERSION")" || digest=""
    [ -n "$digest" ] || die "$repo:$VERSION cannot be read without an account: it was not pushed, or its package is private"
    lines="$lines$repo:$VERSION $digest"$'\n'
  done
  helm="$(helm_program)"
  if is_local; then plain=(--plain-http); fi
  ANONYMOUS="$(mktemp -d)"
  trap 'rm -rf "$ANONYMOUS"' EXIT
  # The command `cluster-deck prepare` prints names this address and version.
  rendered="$(DOCKER_CONFIG="$ANONYMOUS" HELM_REGISTRY_CONFIG="$ANONYMOUS/registry.json" HELM_CACHE_HOME="$ANONYMOUS/cache" \
    "$helm" template check "oci://$CHART" --version "$VERSION" ${plain[@]+"${plain[@]}"} \
    --set deck.name=check,deck.id=k7m2q4xa,defaultSize.cpu=2,defaultSize.memory=8Gi)" \
    || die "the chart $CHART:$VERSION does not render"
  for repo in "$DECK" "$AGENT"; do
    digest="$(awk -v n="$repo:$VERSION" '$1 == n { print $2 }' <<<"$lines")"
    grep -qF "$repo@$digest" <<<"$rendered" || die "the chart $CHART:$VERSION does not install $repo@$digest"
  done
  printf '%s' "$lines"
}

[ $# -ge 2 ] || usage
command="$1"
VERSION="$2"
shift 2
[[ "$VERSION" != *+* ]] \
  || die "version '$(printf '%q' "$VERSION")' has build metadata (+...), which no registry tag can hold: two of them would be published as one version"
[[ "$VERSION" =~ ^[0-9]+[.][0-9]+[.][0-9]+(-[0-9A-Za-z.-]+)?$ ]] \
  || die "version '$(printf '%q' "$VERSION")' is not X.Y.Z"
case "$command:$#" in
  refs:0) printf 'deck=%s:%s\nagent=%s:%s\nchart=%s:%s\n' "$DECK" "$VERSION" "$AGENT" "$VERSION" "$CHART" "$VERSION" ;;
  published:0) cmd_published "$VERSION" ;;
  push:2 | sbom:1 | sign:1 | check:0) "cmd_$command" "$@" ;;
  *) usage ;;
esac
