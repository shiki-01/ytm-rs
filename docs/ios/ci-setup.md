# iOS CI: GitHub Secrets setup

`.github/workflows/ios-testflight.yml` (manual, `workflow_dispatch`) builds the iOS
app for a real device and uploads it to TestFlight. It needs the repository secrets
below. `.github/workflows/ios-build.yml` (the push/pull-request build check against
the iOS Simulator) needs none of these — it builds unsigned.

You already have an active Apple Developer Program membership, so this only covers
*where to find each value*, not how to enrol.

## Signing model

The distribution **certificate** is imported from a secret, but the **provisioning
profile** is not stored anywhere: the workflow passes `-allowProvisioningUpdates`
together with an App Store Connect API key, and Xcode generates and refreshes the
profile by itself at build time. Certificates have a low, Apple-enforced issuance cap
per type, so it's worth pinning the one you already have; profiles don't have that
constraint, so letting Xcode manage one is simpler and never goes stale.

## Secrets to add

Repository → Settings → Secrets and variables → Actions → New repository secret.

| Secret | What it is | Where to get it |
| :--- | :--- | :--- |
| `APPLE_TEAM_ID` | Your Apple Developer Team ID (10-character alphanumeric, e.g. `A1B2C3D4E5`). | [developer.apple.com/account](https://developer.apple.com/account) → **Membership details** → "Team ID". |
| `APPSTORE_API_KEY_ID` | The ID of an App Store Connect API key. | [appstoreconnect.apple.com](https://appstoreconnect.apple.com) → **Users and Access** → **Integrations** tab → **App Store Connect API** → create a key with the **App Manager** role (or stronger) if you don't have one yet. The "Key ID" column shows this. |
| `APPSTORE_API_ISSUER_ID` | That API key set's Issuer ID (one per account, shared by all its keys). | Same **Integrations** → **App Store Connect API** page, shown above the key list as "Issuer ID". |
| `APPSTORE_API_PRIVATE_KEY_BASE64` | The `.p8` private key file for that API key, base64-encoded. | On the same page, **Download API Key** next to the key you created (only downloadable once — save the `.p8` file somewhere safe). Then encode it: `base64 -i AuthKey_XXXXXXXXXX.p8 \| pbcopy` (macOS) and paste the result in as the secret's value. |
| `IOS_DIST_CERTIFICATE_BASE64` | Your **Apple Distribution** certificate and its private key, exported as a `.p12` file, base64-encoded. | In **Keychain Access** on a Mac where the certificate already exists (Xcode → Settings → **Accounts** → your team → **Manage Certificates** → **+** → **Apple Distribution**, if you don't have one yet): find it under **My Certificates**, expand it to show the private key, select both the certificate and the key, right-click → **Export 2 items…** → save as a `.p12`, setting an export password (that password is the next secret). Then: `base64 -i DistributionCert.p12 \| pbcopy`. |
| `IOS_DIST_CERTIFICATE_PASSWORD` | The password you set when exporting that `.p12` file above. | Whatever you typed into the Keychain Access export dialog. |

## Bundle ID and App Store Connect record

Not a secret, but needed once before the first TestFlight upload:

1. [developer.apple.com/account/resources/identifiers](https://developer.apple.com/account/resources/identifiers/list) → **+** → **App IDs** → **App** → register `io.github.grapedjuice.ytm-rs.ios` (the bundle ID `ios/project.yml` builds with) with the **Background Modes** capability (for background audio).
2. [appstoreconnect.apple.com](https://appstoreconnect.apple.com) → **Apps** → **+** → **New App** → platform **iOS**, bundle ID the one just registered. Only the app record is needed; none of the App Store listing fields (screenshots, description) matter for TestFlight-only internal testing.
3. Still in App Store Connect, under that app's **TestFlight** tab → **Internal Testing**, add your own Apple ID as a tester. Builds the workflow uploads become installable there once App Store Connect finishes processing them (usually a few minutes), without any App Review step.

## Verifying it's wired up

Run `.github/workflows/ios-testflight.yml` once from the **Actions** tab
(`workflow_dispatch`). If a secret is missing or wrong, the failure shows up either in
**Import the distribution certificate into a temporary keychain** (bad certificate or
password) or in **Archive (Release, device)** / **Export and upload to TestFlight**
(bad team ID or API key).
