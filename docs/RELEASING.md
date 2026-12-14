# Releasing Perpendiculars

Every push builds the same things a release ships (CI's "Developer preview
bundle" job): `Perpendiculars-<version>.dmg`, `Perpendiculars.zip` and the
command-line `perpendiculars-preview.tar.gz`. A tag makes them a release.

## Making a release

1. Set the version in `Cargo.toml` (`workspace.package.version`) and in
   `apps/macos/Info.plist` (`CFBundleShortVersionString`, and raise
   `CFBundleVersion`). CI refuses a tag that does not match the app.
2. Go through `spikes/stage0/CHECKLIST.md` on a real Mac with the build
   from the commit you will tag (at least the install, the screen window,
   the guest tools and shared folders).
3. Tag and push: `git tag v0.1.0 && git push origin v0.1.0`.
   Without a computer (from a phone), make the tag on GitHub's website
   instead: Releases → Draft a new release → choose a tag → type `v0.1.0`
   → "Create new tag on publish", target the branch to release, write
   the notes and publish. CI then adds the disk image and the rest to
   that release (it is published already, so for the half hour CI takes
   `install.sh` says no release is ready yet). If no CI run starts for
   the tag, start one: Actions → CI → Run workflow, on the tag.
   If a job hangs, cancel the run on its page (… → Cancel workflow) and
   then Re-run failed jobs: the release job adds the files when it
   finishes.
4. CI makes a **draft** release with the disk image, the app as a zip, the
   command-line preview, the source archives of every bundled package
   (QEMU, swtpm, Samba and their libraries: the GPL wants them beside the
   binaries), `install.sh` and `SHA256SUMS`.
5. Write the notes (what is new, what is known not to work), then publish.
   Once it is published (not a draft, not a pre-release),
   `curl -fsSL https://github.com/SoltyC/Perpendiculars/releases/latest/download/install.sh | bash`
   installs it: the script takes the newest release's `SHA256SUMS`,
   downloads the disk image named there, checks it, and copies the app
   into Applications. Try it on a Mac before announcing the release.

Never attach Windows images, product keys or anything else from Microsoft
other than the public Secure Boot certificates already in the firmware
(and Microsoft's generic install keys in `core/unattend`, which activate
nothing).

## Signing and notarization

Without signing, the app runs on other Macs only after
`xattr -dr com.apple.quarantine Perpendiculars.app`, which is fine for
previews but not for a release anyone can download. Signing needs an Apple
Developer Program membership. Then add these repository secrets
(Settings › Secrets and variables › Actions):

| Secret | What |
|---|---|
| `MACOS_SIGNING_IDENTITY` | e.g. `Developer ID Application: Name (TEAMID)` |
| `MACOS_SIGNING_CERT_P12_BASE64` | the Developer ID Application certificate and key, exported as .p12, base64 |
| `MACOS_SIGNING_CERT_PASSWORD` | the .p12's password |
| `NOTARY_API_KEY_P8_BASE64` | an App Store Connect API key (.p8), base64 |
| `NOTARY_API_KEY_ID` | that key's id |
| `NOTARY_API_ISSUER` | the issuer id shown with it |

With them, `tools/release/sign-macos.sh` signs every library and program
inside out with the hardened runtime and secure timestamps (QEMU keeps its
`com.apple.security.hypervisor` entitlement), and
`tools/release/make-dmg.sh` signs the disk image, notarizes it and staples
the ticket. Both scripts also work on a Mac by hand with the identity in
your login keychain.

Still to check on the first signed build: that QEMU under the hardened
runtime starts with Hypervisor.framework and loads its bundled libraries,
and that Samba's `smbd` starts (it is started from QEMU, inside the app).
