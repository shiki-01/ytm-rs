# iOS CI: GitHub Secrets setup

`.github/workflows/ios-testflight.yml` (manual, `workflow_dispatch`) builds the iOS
app for a real device and uploads it to TestFlight. It needs the repository secrets
below. `.github/workflows/ios-build.yml` (the push/pull-request build check against
the iOS Simulator) needs none of these — it builds unsigned.

You already have an active Apple Developer Program membership, so this only covers
*where to find each value*, not how to enrol.

## Signing model

Neither the distribution **certificate** nor the **provisioning profile** is stored
anywhere in the repo or in Secrets: the workflow passes `-allowProvisioningUpdates`
together with an App Store Connect API key, and Xcode generates and refreshes both by
itself at build time, entirely through Apple's cloud signing.

The one thing this leaves behind is a development certificate — the CI runner starts
from a clean macOS image every time, so each run's automatic signing mints itself a new
one. Apple caps how many development certificates of a given type can exist at once,
so left alone these eventually fill that cap and a later archive fails with something
like "maximum number of certificates generated". `.github/scripts/ios-revoke-ci-certs.py`
runs before and after the archive/export steps to delete development certificates whose
name contains "Created via API" (the marker Xcode's automatic signing leaves), so only
the certificates CI itself created are ever touched. The distribution certificate used
for the actual App Store export is managed separately in Apple's cloud and doesn't have
this problem, so it's never pinned or revoked here.

## Secrets to add

Repository → Settings → Secrets and variables → Actions → New repository secret.

| Secret | What it is | Where to get it |
| :--- | :--- | :--- |
| `APPLE_TEAM_ID` | Your Apple Developer Team ID (10-character alphanumeric, e.g. `A1B2C3D4E5`). | [developer.apple.com/account](https://developer.apple.com/account) → **Membership details** → "Team ID". |
| `ASC_KEY_ID` | The ID of an App Store Connect API key. | [appstoreconnect.apple.com](https://appstoreconnect.apple.com) → **Users and Access** → **Integrations** tab → **App Store Connect API** → create a key with the **App Manager** role (or stronger) if you don't have one yet. The "Key ID" column shows this. |
| `ASC_ISSUER_ID` | That API key set's Issuer ID (one per account, shared by all its keys). | Same **Integrations** → **App Store Connect API** page, shown above the key list as "Issuer ID". |
| `ASC_KEY_P8` | The `.p8` private key file's contents for that API key, pasted in as plain text. | On the same page, **Download API Key** next to the key you created (only downloadable once — save the `.p8` file somewhere safe). Open `AuthKey_XXXXXXXXXX.p8` in a text editor and paste its entire contents — including the `-----BEGIN PRIVATE KEY-----` / `-----END PRIVATE KEY-----` lines — as the secret's value. Do **not** base64-encode it first; the workflow writes it out as-is. |

## Bundle ID and App Store Connect record

Not a secret, but needed once before the first TestFlight upload:

1. [developer.apple.com/account/resources/identifiers](https://developer.apple.com/account/resources/identifiers/list) → **+** → **App IDs** → **App** → register `io.github.grapedjuice.ytm-rs.ios` (the bundle ID `ios/project.yml` builds with) with the **Background Modes** capability (for background audio).
2. [appstoreconnect.apple.com](https://appstoreconnect.apple.com) → **Apps** → **+** → **New App** → platform **iOS**, bundle ID the one just registered. Only the app record is needed; none of the App Store listing fields (screenshots, description) matter for TestFlight-only internal testing.
3. Still in App Store Connect, under that app's **TestFlight** tab → **Internal Testing**, add your own Apple ID as a tester. Builds the workflow uploads become installable there once App Store Connect finishes processing them (usually a few minutes), without any App Review step.

## Verifying it's wired up

Run `.github/workflows/ios-testflight.yml` once from the **Actions** tab
(`workflow_dispatch`). If a secret is missing or wrong, the failure shows up either in
**Revoke stale CI development certificates** (bad API key — this step is
`continue-on-error`, so check its log even though it won't fail the run) or in
**Archive (Release, device)** / **Export and upload to TestFlight** (bad team ID or API
key).
