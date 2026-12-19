# Scoped deliveries

Declare one OutboxDecl<Envelope> per operation and register
Registry::deliver with deliver::<YourWorker>. Post Envelope::new in the
transaction with a stable per-account, per-operation idempotency key.
Version 1 stores kind, resource, action, account, principal, object and
opaque bytes. The header consumes 28 bytes of the existing parcel limit.
Only include identifiers safe for durable storage. The envelope conveys
a request, never a serialized grant.

A trusted worker fixes the kind. For delegated work resolve must reload
the current subject, object, membership and policy for the intended
operation. Only matching fresh Allowed evidence reaches apply. Recheck
inside a write transaction if policy can change before commit. Scheduled
work additionally requires the configured service principal for the account.
A transient lookup error can request retry. All other denials fail the claim.

Notifications cannot call apply. Implement notify to validate the key,
account and payload against the committed receipt before performing
the external effect. The default refuses. This hook permits a notification
of a committed event even after the actor has left. The receiver owns
deduplication across delivery attempts. A successful enqueue alone never
establishes authority for a second write.

Run link/scoped_jobs/check.sh for the SQLite restart, duplicate delivery,
changed membership, two-account, service identity and codec cases.
Tests use a fixture resolver. No live identity provider is required.
