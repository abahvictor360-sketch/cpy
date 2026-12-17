# cpy on Google Play

Everything needed for the Play Console, in the order the Console asks for it.

- Package name: `app.cpy.android` (permanent once uploaded)
- Upload file: `cpy-play.aab` from the GitHub release, or
  `src-tauri/gen/android/app/build/outputs/bundle/universalRelease/app-universal-release.aab`
- Upload key: `~/.tauri/cpy-android.jks` (signs the bundle; enroll in Play App Signing so Google holds the app signing key)
- Privacy policy: https://cpy-app.vercel.app/privacy
- Website: https://cpy-app.vercel.app

## Store listing

**App name** (30 max)

    cpy: Shared Clipboard

**Short description** (80 max)

    Copy on your phone, paste on your PC. Text, photos and files, end-to-end encrypted.

**Full description** (4000 max)

    cpy shares your clipboard between your phone and your computer. Copy text, a photo or a file on one device and paste it on the other.

    PAIR ONCE
    Open cpy on your computer and press Show code. On your phone, tap Scan and point the camera at the code. That's it: your devices remember each other.

    SEND FROM YOUR PHONE
    • Share to cpy from any app: links, text, photos, videos and files
    • Tap Send clipboard in cpy
    • Add the Send clipboard quick tile for one tap from anywhere

    RECEIVE ON YOUR PHONE
    • Text lands on your clipboard, ready to paste
    • Photos and videos are saved to your gallery (cpy album)
    • Other files are saved to Download/cpy

    PRIVATE BY DESIGN
    • End-to-end encrypted: only your own paired devices can read what you send
    • On the same Wi-Fi, devices talk directly. Nothing goes through our servers
    • No account, no ads, no analytics, no tracking

    WORKS ACROSS NETWORKS
    Set up your own relay server and your devices can sync from anywhere. Items wait up to 24 hours, still encrypted, if the other device is offline.

    Get cpy for Windows at cpy-app.vercel.app.

    Note: Android only lets apps read the clipboard while they are open. That's why cpy sends from the Share menu, the Send clipboard button and the quick tile.

**App category:** Tools
**Tags:** Clipboard, File transfer, Productivity
**Contact email:** use a contact address you are happy to show publicly (Play requires one).

## Graphics

| Asset | File |
|---|---|
| App icon 512 x 512 | `icon-512.png` |
| Feature graphic 1024 x 500 | `feature-graphic-1024x500.png` |
| Phone screenshots (2 to 8) | `screenshot-*.png` |

## App content forms

**Privacy policy:** https://cpy-app.vercel.app/privacy

**Ads:** No, the app does not contain ads.

**App access:** All functionality is available without special access. No login. (A reviewer can see the app work without a second device; pairing needs a PC running cpy.)

**Content rating questionnaire:** Category "Utility, productivity, communication, or other". Answer No to violence, sexual content, language, controlled substances, gambling. Users can share content with each other: No (only with their own devices). Expected rating: Everyone / PEGI 3.

**Target audience:** 18 and over (simplest; avoids Families policy). Not designed for children.

**News app:** No.

**Government app:** No.

**Financial features:** None.

**Health:** None.

### Data safety

Does your app collect or share any of the required user data types? **No.**

Why: cpy has no servers that receive user data. Items go directly from one of the user's devices to another, end-to-end encrypted. Google's definition excludes data processed only on the device and data sent end-to-end encrypted that the developer cannot read. A relay, if the user sets one up, is the user's own server and carries only encrypted data.

- Is all user data encrypted in transit? **Yes.**
- Do you provide a way for users to request that their data be deleted? **Yes** (Clear history, Unpair, uninstall; nothing is stored by the developer).

### Permissions declarations

**Foreground service (FOREGROUND_SERVICE_SPECIAL_USE)**

Play asks for a description and usually a short video.

    Use: cpy keeps a foreground service running so it can receive clipboard items and files sent from the user's own paired computer over the local network, and keeps a Wi-Fi multicast lock so the two devices can find each other (mDNS). The service starts when the user opens cpy and shows a persistent "cpy is on" notification with a Stop button; Stop ends the service and closes cpy. No other foreground service type fits: the work is user-initiated peer-to-peer sync on the local network, not media, location, data sync to a server, or a phone call.
    User impact if deferred: items sent from the computer would not arrive until the user opens cpy again, which defeats the purpose of a shared clipboard.

Video: record the phone screen while copying text on the PC and showing it arrive on the phone with cpy in the background (the persistent notification visible).

**Camera:** used only to scan the pairing QR code (declared through the barcode scanner).

## Testing before production

New personal developer accounts must run a **closed test with at least 12 testers for 14 days in a row** before they can apply for production. Steps:

1. Play Console, Test and release, Testing, Closed testing: create a track and upload the bundle.
2. Add testers by email list or Google Group (at least 12 people who keep it installed).
3. After 14 days, apply for production access from the Dashboard.
