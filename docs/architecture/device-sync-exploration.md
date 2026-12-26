# Wealthfolio sync and hosting: exploration notes and decision

Date of decision: 2026-12-26

Do not commit or share publicly as it stands: section 4 summarises a possible
security weakness that has not been reported or verified.

## Decision

**For now: subscribed to Connect device sync at USD 21.75 for one year, and paired
devices.**

- The amount matches the Basic annual price of USD 29 with 25% off (code
  `NEWYEAR25`, first year only). Expect renewal at the regular price.
- The R2/S3 sync option will not be built for now.

### Why

- The installed apps keep a local copy, so they work offline.
- Desktop, iOS, Android and self-hosted are listed as supported.
- Building R2 sync would mean writing and maintaining a transport, device
  membership and pairing.

### Follow-ups

- [ ] Compare totals and transaction counts on every paired device.
- [ ] Keep a separate export outside Connect, and store the backup recovery code.
- [ ] Test an offline edit on two devices, then reconnect and compare.
- [ ] Use the official apps for real data; keep the `.dev` build for test data.
- [ ] Set a reminder before the renewal date.
- [ ] Decide whether to report the findings in section 4 to the maintainers.

### Revisit if

- Sync loses or duplicates data.
- The price or terms change.
- Not depending on a company's server becomes important.

## 1. Building the app

| Item | Outcome |
|---|---|
| `pnpm build` seemed to produce no output | It had succeeded; the build only logs warnings. Output is in `dist/` |
| macOS bundle | Failed: no signing identity for the configured Developer ID. Not fixed |
| Android APK | Installed JDK 17, NDK 27.0.12077973 and `rustup`. Restored the Gradle wrapper to 8.14.3 after 9.7.1 broke the build. A successful rebuild was not confirmed |

## 2. How sync works today

### Broker sync (Connect)

Fetches connections, then accounts, then activities and holdings per account.
The self-hosted server runs it every 4 hours; desktop runs it at startup or on
request.

### Device sync

```mermaid
flowchart TD
    T[Trigger: timer, local write, resume] --> P{Paused?}
    P -->|yes| S[Stop]
    P -->|no| R[Reconcile with cloud]
    R -->|nothing to do| S
    R -->|snapshot needed| B[Restore snapshot]
    R -->|changes| U[Push sync_outbox, encrypted]
    B --> U
    U --> D[Pull events after cursor]
    D --> A[Decrypt and apply, last writer wins]
    A --> K[Acknowledge and record outcome]
```

- `sync_outbox` is a table in the local SQLite database, not a folder.
- Rows are written with the data change, even on a device that never enrolled.
- Only manually entered prices sync. Each device downloads provider prices itself.
- Imported broker records stay out of the outbox.
- Enrollment: the first device creates the root key; later devices pair.
- Pairing: QR or typed code, key exchange, a 6-digit number to compare, then the
  root key is sent encrypted.

## 3. Existing data and development builds

- Sync does not merge two databases. The first device supplies the data; a device
  paired later has its synced data replaced.
- Release and development builds use separate folders
  (`com.teymz.wealthfolio` and `com.teymz.wealthfolio.dev`).
- The repository `.env` holds placeholder Connect sign-in settings, so local
  builds cannot sign in.

## 4. Review findings

Full detail: [device-sync-review.md](device-sync-review.md). These come from
reading code. None was reproduced, and the cloud service was not visible.

| Severity | Finding |
|---|---|
| Critical | An incoming change that fails to apply is skipped and the cursor moves on |
| High | One permanent push error marks the whole batch dead |
| High | Key rotation can drop unsent edits |
| High | Retry delays can reorder changes |
| High | Concurrent edits to one record lose one of them |
| High | A hostile relay might defeat the 6-digit pairing check |

These apply to the subscribed service, since it uses the same engine.

## 5. Alternatives explored

### Shared folder or R2/S3 sync (design only)

- A shared SQLite file is unsafe on network or cloud-synced folders.
- Proposed instead: encrypted, immutable segment files per device, with
  dependency tracking, a cursor stored in the database, signed membership, QR
  pairing and snapshots.
- It replaces data transfer only, not the server's web access or scheduled jobs.

### Queues (AWS SQS, Azure)

Likely cheap, but a poor fit: one consumer per message, limited retention, no
history for new devices.

### Object storage free tiers

Cloudflare R2 looked best (10 GB, 1M write/list and 10M read operations a month,
no expiry). S3 and Azure Blob allowances are time-limited.

### Self-hosted server

- Runs from the official Docker image; web access only.
- The Tauri apps cannot use it as a backend, but it can take part in device sync.
- Free hosting candidate: Oracle Always Free, with a risk of idle reclamation.
  Docker and Tailscale setup steps were given; they were not run.

Pricing and free-tier figures were gathered on 2026-12-26, often from third-party
sites. Check them before relying on them.

## Sources

- https://wealthfolio.app/connect/
- https://wealthfolio.app/connect/learn-more/
- https://wealthfolio.app/docs/guide/self-hosting/
- https://developers.cloudflare.com/r2/pricing/
- https://docs.aws.amazon.com/AWSSimpleQueueService/latest/SQSDeveloperGuide/quotas-messages.html
- https://docs.oracle.com/en-us/iaas/Content/FreeTier/resourceref.htm
