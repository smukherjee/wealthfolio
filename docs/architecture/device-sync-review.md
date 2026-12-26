# Device sync: shortcomings and solutions

Scope: the existing engine (`crates/device-sync`, `crates/storage-sqlite/src/sync`)
and the proposed shared-folder extension for desktop and mobile.

Method: code reading only. Nothing below was reproduced with a test. Line numbers
are approximate. The cloud service is not in this repository, so server-side
safeguards could cover some findings.

Severity: **Critical** = silent data loss or divergence. **High** = data loss or a
stall in a plausible case. **Medium** = correctness or operability. **Low** = hardening.

## Part A. Existing engine

### A1. Failed events are skipped and the cursor still advances (Critical)
`apply_replay_attempt_tx` (`app_sync/repository.rs` ~1485) reports a failing event
as a culprit. `apply_remote_events_lww_batch` (~3973) marks it skipped, logs a
warning and returns success. The engine then moves the cursor and acks. The
per-event fallback in `engine/mod.rs` ~1180 does the same. The code comment says
"dead-lettered", but I found no place where the event is stored.

Impact: this device differs from the others permanently, with only a log line.
An event that arrives before its parent, on a different page, is one way to get there.

Solution: add a `sync_quarantine` table holding the full event and error, written in
the same transaction. Retry it after later pages apply. Show a count in the UI and
offer a re-bootstrap.

### A2. Other silent skips (High)
Unknown entities are skipped with a warning (`engine/mod.rs` ~1067). The apply code
also skips some quotes, accounts and snapshots by setting
`applied_entity_change = false`.

Solution: record every skip with a reason code. Quarantine the ones that a later
app version or later data could apply.

### A3. One permanent push error kills the whole batch (High)
On `ApiRetryClass::Permanent`, every ID in the batch (up to 500) is marked dead.
Dead rows are pruned after 30 days.

Solution: bisect the batch, or use per-event results from the server, and mark only
the offending event dead. Do not prune dead rows without telling the user.

### A4. Key rotation discards unsent edits (High)
On a key version mismatch, pending events with an older key version are marked dead.
The outbox stores plaintext and encryption happens at push, so they need not be lost.

Solution: once the device holds the new key, update `payload_key_version` and push
them again.

### A5. Retry backoff can reorder changes (High)
`list_pending_outbox` (`repository.rs` ~3747) leaves out rows whose `next_retry_at`
is in the future, but returns newer rows. A newer update or delete can therefore be
sent before the older create it depends on. Ordering is by the `created_at` string.

Solution: order by a monotonic local sequence and stop at the first row that is not
yet due.

### A6. Conflict resolution replaces whole rows (High)
Outbox payloads serialize the model, and replay writes the fields it receives. If A
edits a note and B edits an amount on the same activity, one edit is lost.

Solution: keep a version per field, or send changed fields with their base version
and merge. At minimum, keep the losing version so the user can restore it.

### A7. Ordering depends on device clocks (Medium)
`should_apply_lww` compares client timestamps, then event IDs.
`causal_client_timestamp_tx` only keeps a new write above what this device has
already seen for that entity. A fast clock wins concurrent edits, and its future
timestamp spreads to other devices.

Solution: use a hybrid logical clock and reject or clamp timestamps too far ahead.

### A8. Delete beats a concurrent edit (Medium)
For most entities a delete always applies, and later updates to that ID are refused
whatever their timestamps. This looks deliberate, but the lost edit is invisible.

Solution: keep the rule and surface the conflict, with an option to recreate.

### A9. Errors are classified by message text (Medium)
`is_transient_storage_error` matches substrings. A transient error it does not
recognise is treated as permanent, which leads to A1.

Solution: classify by SQLite result code, and default to retry with a limit.

### A10. The pull loop trusts the transport (Low)
It rejects a cursor that goes backwards, but `has_more = true` with an unchanged
cursor loops forever.

Solution: require progress whenever `has_more` is true.

### A11. Two stale-cursor paths behave differently (Low)
A pull error sets `needs_bootstrap = true`. The `gc_watermark` check only returns a
`stale_cursor` failure. I did not check how callers handle the second.

Solution: return the same result from both.

### A12. Envelope does not protect order or completeness (Low with a trusted server)
`wf-ev2` authenticates event metadata, not sequence. A relay can drop, reorder or
replay events. Metadata such as entity ID and timestamp is authenticated but not
encrypted.

Solution: add a per-device sequence number and previous-event hash to the
authenticated data.

### A13. Outbox growth and exposure (Low)
A never-enrolled device still writes outbox rows, and pending rows are never pruned.
Payloads are plaintext in the database, so they rely on database encryption.

Solution: do not queue until enrolled, and take a snapshot at enrollment.

### A14. Remote changes wait for the timer (Low)
Local writes wake the engine. I saw no trigger for remote changes besides the
5-minute interval, app resume and manual runs.

Solution: add push notification or long polling; in folder mode, a file watcher.

### A15. A hostile relay could defeat the pairing number check (High)
The session key and six-digit number come only from the ECDH exchange
(`pairing.rs`, `compute_sas`). Neither side commits to its public key first, and
the pairing code is not mixed into the key. A relay that swaps keys can try about a
million key pairs until both screens show the same number, then read the root key.

Solution: put the issuer's public key and a long one-time secret in the QR code and
mix the secret into the key derivation. For typed codes, use commit-then-reveal or
a PAKE. Not tested, and the cloud service was not reviewed.

## Part B. Shared-folder extension

This part also corrects the earlier sketch in three places: B1, B2 and B3.

### B1. Arrival order is not causal order (Critical)
Because of A1, the engine cannot be relied on to wait for a missing parent.
"Retry such events" in the transport is not enough after they have been handed over.

Solution: each segment carries a dependency vector (the highest sequence it had seen
from every device). The transport releases a segment only when those are present.
Fix A1 as well.

### B2. A locally assigned cursor is fragile (Critical)
If the file index is lost or rebuilt, numbering changes and the cursor points at the
wrong events.

Solution: keep the index in the same SQLite database, updated in the same
transaction as the cursor, or replace the single cursor with one per device.

### B3. One file per event will not scale (High)
An import of thousands of activities makes thousands of files, which is slow through
Android storage access and cloud providers.

Solution: immutable segment files, one per push, named `<device-seq>.seg`. Encrypt
the whole segment so entity metadata is hidden.

### B4. Partial, duplicate, conflict and missing files (High)
Solution: accept only known names, verify authentication before use, require
contiguous per-device sequences, and wait and report when there is a gap.

### B5. No one decides who is a member (High)
With one shared key, any holder can write as any device, and removing a device
cannot take the key back.

Solution: per-device signing keys and a signed member list. Revocation creates a new
random root key, not only a new version derived from the old one.

### B6. No new-device or recovery path (High)
Cloud pairing, snapshot and restore call the cloud directly.

Solution: share the key by QR code. Publish encrypted snapshots to the folder with
the per-device sequences they cover.

### B7. Cloud and folder modes share one outbox (High)
`sent` is a single flag, so two destinations would each miss events.

Solution: make the modes exclusive, or track delivery per destination. Switching
modes should start from a snapshot.

### B8. No version gate (Medium)
The server currently tells old apps to update.

Solution: put a format and minimum app version in each segment header. Stop and
prompt on anything newer; never skip it.

### B9. Unbounded growth (Medium)
Solution: each device publishes what it has applied. Delete segments only when a
snapshot covers them and every current member has applied them. Expire absent
devices and make them re-bootstrap.

### B10. Folder access on mobile (Medium)
iOS needs a security-scoped bookmark; Android gives `content://` addresses. Access
can be revoked, cloud files may not be downloaded yet, and sync should be expected
only while the app is open. These points are from general platform knowledge.

Solution: a small `SharedFolder` interface with per-platform versions, explicit
"folder unavailable" and "waiting for download" states, and early device tests.

### B11. Clock skew with no server (Medium)
Solution: the hybrid logical clock from A7, plus a warning when a peer's segment
times are far from local time.

## Enrollment and pairing in folder mode

1. **Create:** the first device makes a vault ID, a random root key, its own signing
   and exchange keys, a signed member list and a printable recovery key.
2. **Invite:** it shows a QR code with the vault ID, its public key and a one-time
   secret that expires.
3. **Join:** the new device picks the folder, scans the code and writes a join
   request protected by the secret, containing its public keys.
4. **Approve:** the first device shows the name, the user confirms, and it writes
   the root key encrypted to the new device plus an updated member list.
5. **Bootstrap:** the new device loads a snapshot, then applies later segments.
6. **Remove:** generate a new random root key, encrypt it to the remaining devices
   and publish a member list with a higher epoch.

The engine can keep using `device_id`, `root_key` and `key_version` from the
keychain. Membership is new code; it can reuse `crypto.rs`, apart from signing keys.

## Order of work

1. **Stop the losses:** A1, A2, A3, A4, A5. These help cloud users today.
2. **Make failures visible:** A9, A10, A11 and a sync health screen.
3. **Folder prototype, two desktops:** B1 to B4, B7.
4. **Membership and recovery:** B5, B6, B8, B9.
5. **Mobile:** B10, with an Android test first.
6. **Merge quality:** A6, A7, A8. These change the event format, so decide on the
   hybrid clock before step 3 freezes the segment format.

## Tests to write first

- A child event on an earlier page than its parent: it must end up applied.
- One invalid event in a batch of 500: the other 499 must be sent.
- Key rotation with pending edits: all must arrive.
- A create in backoff followed by an update: order must hold.
- Folder mode: segments delivered late, twice, truncated and out of order.
- Two devices with clocks an hour apart.

## Not reviewed

The cloud service, `engine/restore.rs`, `transfer.rs`, `runtime.rs`, cloud backups, broker activity patch queueing and the
frontend. This list of shortcomings is therefore not complete.
