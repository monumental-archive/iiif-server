# Security assurance case

Why this project's security requirements are met: the threat model, the
trust boundaries, the design argument, and the argument that common
implementation weaknesses are countered.

The requirements themselves — what a user can and cannot expect — are
stated in the threat model below. This document is the evidence
that they hold, and it is deliberately written to be falsifiable: every
claim below names the mechanism that enforces it and the place it is
checked, so a reader can go and disagree with the specific thing rather
than with the posture.

## Threat model

Ordered by exposure — how close each threat sits to an unauthenticated
attacker.

**Request URLs are fully hostile.** The server is designed to sit on the
public internet with no authentication in front of it (auth is the reverse
proxy's job, see below). Every byte of the request path — the IIIF
region/size/rotation/quality/format grammar, the identifier, the v2.1
translation layer — is attacker-controlled. This is the primary threat and
receives the most machinery: a typed grammar, property tests over
round-trips and canonicalization, property tests that serve random
requests to pixels, and the fuzz targets `url_grammar`, `v2_grammar`,
`identifier` and `front_door`, which hands whole requests to the HTTP
layer.

**Identifier resolution is an escape-target.** An identifier maps to a
path or object key. Path traversal, absolute-path injection and
encoding-confusion are the obvious attacks, and they are the reason
identifier resolution is fuzzed separately from the grammar rather than as
part of it.

**Source masters are semi-trusted.** An operator curates what is in the
image root or the bucket. A hostile master is therefore an availability
problem rather than a code-execution problem — but only because every
decoder is Rust that meets the bar in
[the design spec](design-spec.md). A fuzz target for each decoder covers
this path, `master_tiff`, `master_jpeg2000`, `master_jpeg`, `master_png`,
`master_gif`, `master_webp`, `master_bmp`, `master_pnm` and `master_jxl`, with
the image request drawn from the same input. If a decoder here
were C, this row would be the most serious in the table instead of the
least.

**Supply-chain substitution.** Someone convinces an operator to run bytes
we did not build — a forged image, a tampered binary, a poisoned
dependency, a compromised CI run laundering an artifact.

**Build-time compromise.** A malicious or compromised action, a cache
poisoned between build and sign, or an exfiltration attempt from a job
that holds a token.

**Explicitly out of scope**, and closed as such when reported:

- Volume denial of service. Bounded concurrency and published limits are
  the mitigation; absorbing arbitrary traffic is the deployment's job.
- Resource exhaustion from a master an operator chose to serve.
- Anything requiring write access to the source root — that is already
  inside the trust boundary.
- Confidentiality of served content. The server holds no secrets, has no
  users, and stores no state; there is nothing to keep confidential.
- Missing authentication and missing TLS, both deliberately out of scope.

## Trust boundaries

**Request → typed value.** The outermost boundary. Untrusted text becomes
a typed request only by passing the grammar in
[grammar.rs](../crates/core/src/grammar.rs); nothing downstream accepts a
string where a parsed value is expected. There is no second parser and no
lenient path — a request either parses into the type or is rejected with a
spec-defined error.

**Identifier → source location.** Resolution
([ident.rs](../crates/core/src/ident.rs)) is the only place an
attacker-influenced string becomes a filesystem path or object key, and it
is fuzzed as its own target. On Windows a local root also refuses a segment
with a colon, a second name of a file there
([lib.rs](../crates/sources/src/lib.rs)).

**Storage seam.** The `Source` trait
([source.rs](../crates/core/src/source.rs)) is the boundary between the
pixel pipeline and storage. Bytes arriving from a local file or an
object-store range read are untrusted-in-format even when the operator is
trusted, and cross into the decoders only through the codec layer.

**Process boundary.** The server is stateless and holds no credentials for
the data it serves beyond the object-store configuration it is given. The
container image is `FROM scratch` with no shell, so a hypothetical
code-execution bug lands in a process with no interpreter, no package
manager and nothing to pivot into.

**Publish boundary.** What CI builds versus what a consumer pulls. The
publish workflow proves these identical before anything signs them: the
image is pushed, pulled back by digest and smoke-tested, and only then
signed and attested. Attestation happens last and only on proof, because
Sigstore is append-only and a wrong attestation is permanent. The
official IIIF validators run on both sides of this boundary and not in
it: the gate runs them against the server built from every pull request,
and the Monday audit runs them against the published image of the current
release.

## Secure design principles

**Economy of mechanism.** The IIIF scope is fixed, and the refusals are
written down by name in
[MAINTENANCE.md](../MAINTENANCE.md#what-is-fixed-and-what-is-not)
rather than made case by case, so the APIs a request can reach do not
grow. The kinds of master may: each is decided in an issue, and only a
decoder in Rust reads one. There is no switch for a part of the
IIIF surface, no plugin mechanism, no embedded scripting and no
configuration language — the things that most often turn a parser bug into
a compromise are absent by construction rather than by discipline.

**Fail-safe defaults.** Parsing is fail-closed: unknown, malformed or
out-of-range input is rejected with a spec-defined error rather than
coerced. Limits (`maxWidth`, `maxHeight`, `maxArea`) are published in
`info.json`, so a client is told the boundary rather than discovering it
by being cut off. Backpressure is explicit: admission and decode
concurrency are bounded by semaphores in
[app.rs](../crates/server/src/app.rs), and a full queue returns 503 with
`Retry-After` rather than queueing without bound or dying.

**Complete mediation.** One implementation of the grammar, used by both
the 3.0 and 2.1 surfaces — the v2.1 layer
([v2.rs](../crates/core/src/v2.rs)) translates into the same typed request
rather than parsing independently. There is no bypass path, no
"compatibility" parser, and no cache that could serve an unvalidated
response.

**Least privilege.** Workflow tokens are read-only at the top level with
write scopes declared per job. Egress is controlled per job with
step-security/harden-runner. Publishing uses OIDC — the signing identity
is the workflow path at the tag, so there is no long-lived signing key to
steal, and a consumer can require exactly that identity. Jobs whose output
gets signed disable the tool cache, so a poisoned cache entry cannot be
laundered into an attested artifact.

**Defence stated at its true strength.** The security property is "zero C
parses untrusted input, anywhere in the product" — not "no C anywhere".
The optional mimalloc allocator and the ring crypto cores are C that
parses nothing, though ring's does run over bytes from the network.
Stating the property this precisely is itself part of the design: an
overclaim that fails audit destroys the credibility of the claims that
are true.

## Common implementation weaknesses, countered

| Weakness class | Countermeasure | Evidence |
| --- | --- | --- |
| Memory corruption (CWE-119 family) | `unsafe_code = "forbid"` workspace-wide; every decoder is pure Rust including JPEG 2000/HTJ2K and JPEG XL, and one that holds `unsafe` code is maintained and has a seed in the nightly fuzz run under AddressSanitizer | `Cargo.toml`; the dependency doctrine in design-spec.md |
| Crash, hang or panic on hostile input | The `cargo-fuzz` targets `url_grammar`, `v2_grammar`, `identifier` and `front_door`, and a `master_*` target for each decoder, compile in the gate on every commit (`lint:fuzz-build`, `--locked`) and run under AddressSanitizer on the nightly deep-tests run (`audit:fuzz`) | `fuzz/fuzz_targets/`, `mise.toml`, `mise.rust.toml`, `mise.fuzz.toml`, `ci.yml`, `deep-tests.yml` |
| Parser differentials between the two API versions | One grammar, one typed request; v2.1 translates rather than re-parses; property tests over round-trip and canonicalization | `grammar.rs`, `v2.rs` |
| Spec-conformance drift presenting as a security bug | Official IIIF validators (3.0 and 2.1, every level), from a hash-locked project, run in the gate against the server built from every pull request, and on the Monday own-audits run against the published image of the current release (`audit:iiif-validate`); a run passes only when the tests that fail are exactly those listed as broken in the validator itself; they do not run in the publish path | `crates/server/tests/conformance_iiif_*.rs`, `crates/harness/src/validator.rs`, `tools/iiif-validator/uv.lock`, `mise.rust.toml`, `own-audits.yml` |
| Path traversal / identifier confusion | Dedicated resolution layer with its own fuzz target | `ident.rs`, `fuzz/fuzz_targets/identifier.rs` |
| Decompression bombs and unbounded work | Published `maxWidth`/`maxHeight`/`maxArea`, bomb guards, a limit on the memory of each JPEG XL decode, bounded decode pool with 503 + `Retry-After` | `info.rs`, `app.rs` |
| Known-vulnerable dependencies | cargo-deny against the RustSec advisory feed weekly on the Monday dependencies run (`audit:deny`); dependency review on every PR; Renovate for updates; Trivy scans the published image for vulnerabilities, report-only, in the publish path | the organisation's `mise/deny-org.toml`, `dependencies.yml`, `dependency-review.yml`, `publish.yml` |
| Permissive-licence and dependency-substitution risk | cargo-deny licence, bans and sources checks; one committed lockfile for the workspace, the fuzz harness included; gated `--locked` | the organisation's `mise/deny-org.toml`, `deny.toml`, `Cargo.lock` |
| Undetected code-level defects | clippy at every group including restriction, `-D warnings`, in the gate (`lint:rust`); the one form of exception is `#[expect]` with a written reason, which fails the gate once the lint it excuses stops firing, and `#[allow]` is itself refused; CodeQL default setup for `rust` and `actions` | `Cargo.toml` lint table, `ci.yml`, CodeQL default setup |
| Workflow-level attacks (injection, cache poisoning, impostor actions) | arbitre at its pedantic profile, offline on every commit (`lint:actions`) and online weekly on the Monday dependencies run (`audit:actions`); every action pinned by SHA | `ci.yml`, `dependencies.yml` |
| Leaked credentials | gitleaks over the full history in the gate (`lint:gitleaks`), which the pre-push hook also runs, and trivy's secret scanner (`lint:trivy`); no scan runs on staged changes any more | `ci.yml`, `lefthook.yml` |
| Artifact substitution | org-signer Sigstore attestation, SLSA build provenance, pull-back-and-verify before signing, and a documented consumer verification command | `publish.yml`, `docs/deployment.md` |

## Why this is believed sufficient, and what remains

The argument is not that no defect exists. It is that the classes of
defect that turn into remote code execution in comparable software —
memory-unsafe image decoding, lenient parsers with bypass paths,
unpinned build inputs, unverifiable artifacts — are structurally absent
rather than merely untriggered, and that the classes that remain fail
toward a visible error rather than toward silence.

Residual risks, stated plainly:

- **A logic defect in the pixel pipeline** could produce a wrong image
  without crashing. Golden and differential tests against independent
  implementations are the mitigation, and they are the reason those tests
  exist rather than only unit tests.
- **The tracked dependency class can still produce advisories.** The
  honest claim in MAINTENANCE.md is a handful of interventions a year, not
  zero. Pure-Rust decoders demote those from RCE-class to mostly
  DoS-class; they do not eliminate them.
- **A compromise of the maintainer's GitHub account** would defeat the
  publish-boundary controls, because the signing identity is a workflow in
  this repository. Branch protection, required status checks and tag
  immutability raise the cost; they do not remove it.
- **The published Branch-Protection score stops short of full marks, and
  cannot be raised.** `main` is governed by rulesets with no bypass
  actors: pull requests required, strict status checks, linear history,
  signed commits, no force-push, no deletion. Those rules live in a
  ruleset rather than in classic branch protection specifically so that
  OpenSSF Scorecard can read them — the ruleset API is public, whereas
  the classic settings need an admin token the workflow deliberately does
  not hold. The score still stops at 4/10, because the remaining points
  require approving reviewers, CODEOWNERS review and last-push approval,
  none of which a single-maintainer project can satisfy. The gap is the
  review tier, not an absent control.

This document is reviewed when the threat model changes — a new input
class, a new trust boundary, or a new publishing path — and at minimum
whenever a security review is performed.
