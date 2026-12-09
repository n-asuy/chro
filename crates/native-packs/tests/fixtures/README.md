These are test-only metadata signed with a disposable minisign key. Only its
public key is committed. The payload is the ASCII transport fixture in tests.rs,
not executable code. Never use this public key as a release trust anchor.

Every rejected JSON has a valid signature and violates one independent manifest
constraint. Tests first verify its signature, then require semantic rejection.
The positive fixture exercises transport/cache integrity; native-library tests
require a separate real signed image and a hardened host from the same publisher.
An ad-hoc test executable must fail production native admission.

`signer-a.der` and `signer-b.der` are disposable self-signed public certificates
with the same subject/team text and different keys/serials. No private key is
retained. They test certificate extraction and exact leaf matching only; they
are not Apple certificates, trusted publishers or positive native admission
fixtures. Production Apple-chain/hardened-runtime checks remain mandatory.
