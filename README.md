<p align="center">
  <img src="ui/icon.svg" alt="Signy icon" width="128" height="128">
</p>

<h1 align="center">Signy</h1>

<p align="center">
  <b>Sign PDFs on your own computer. Nothing is uploaded.</b><br>
  A local, Windows-first electronic signing app, built with Rust and Tauri 2.
</p>

<p align="center">
  <a href="LICENSE"><img alt="License: GPL-3.0-or-later" src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue"></a>
  <img alt="Status: preview" src="https://img.shields.io/badge/status-preview-orange">
  <img alt="Built with Rust" src="https://img.shields.io/badge/built%20with-Rust-b7410e">
  <img alt="Shell: Tauri 2" src="https://img.shields.io/badge/shell-Tauri%202-24c8db">
  <img alt="Platform: Windows" src="https://img.shields.io/badge/platform-Windows-0078d4">
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="#features">Features</a> ·
  <a href="#building-for-development">Building</a> ·
  <a href="#documentation">Documentation</a> ·
  <a href="#license">License</a>
</p>

Signy places signature, initials, date, text and checkbox fields on a PDF, collects each signer's answers, and seals the result. Documents, signatures and keys stay on your computer. Signy goes online only for digital signature levels that need a timestamp server. The engine is in Rust, and the window is a Tauri 2 app that runs on WebView2.

> **Preview.** The window has been built and launched, but it has not yet been tested by hand on a wide range of PDFs. Try a few real documents before you use it for anything important.

## Features

- **Sign.** Open one PDF or several, place fields, have each signer fill theirs, then *Sign and seal*. Each document has its own fields.
- **Bulk sign.** Place fields once and every document gets them. Optionally fill text and date fields from a CSV with one row per document, or one row per copy of a single document.
- **Drag and drop.** Drop PDFs or a folder to sign them, a CSV in Bulk sign, an image in Signatures, or a signed PDF in Verify.
- **Fields.** Signature, initials, date, text and checkbox fields, with a required flag, a default value, a signer assignment, and CSV column mapping for bulk signing. A field tool stays on until you press *Done* or Escape. Each field has an × to remove it, and a chosen signature can be removed before you sign.
- **Multiple signers.** Add signers, assign each one fields, then capture each signer's signature in turn.
- **Templates.** Save where the fields go under a name, then click the name to put them on another document.
- **Signature library.** Draw, type or upload a signature (PNG or JPEG, with optional white-background removal). Rename, set a default for each kind, or delete.
- **Frequent signatures.** Every use is counted. The most used signatures appear as quick-access chips while signing, on the Bulk sign screen, and at the top of the library.
- **Certificate of Completion.** An optional last page listing the document hash, the signers, the time, and every field value.
- **Tamper-evident seal.** Each signed PDF carries a seal inside it, recording the hashes with an Ed25519 signature. The **Verify** tab checks it. There are no extra files to keep with it.
- **Digital signatures (PAdES).** Sign with your own certificate file, Windows certificate or USB token, at levels B-B to B-LTA. See [Digital signatures](#digital-signatures-pades).

Envelope status, reminders, email delivery, remote signing links, identity checks (SMS, ID scan) and payments are **not included**. They need a server or a network, and Signy is local by design.

### Private by default

Documents, signatures and keys stay on your computer. Signy sends nothing over a network unless you choose a timestamped digital signature, and never sends your document.

### Digital signatures (PAdES)

With a certificate of your own, Signy also signs the PDF itself, so other PDF programs can check it. Choose **Certificate file** (`.p12` or `.pfx`) or **Windows certificate or USB token** under *Digital signature*. A certificate signature needs no fields.

| Level | Adds | Goes online |
|---|---|---|
| B-B | The signature | No |
| B-T | A trusted timestamp | Yes, to the timestamp server you enter |
| B-LT | Certificates and revocation lists, so it can be checked later | Yes, also to your issuer's revocation list |
| B-LTA | An archive timestamp over all of it | Yes |

- Only a fingerprint (hash) goes to a timestamp server, never the document. If a level cannot be reached, signing stops with an error. Signy never quietly produces a weaker one.
- The password of a certificate file is asked each time and never saved. Keys are used through Windows and never copied into Signy's folders.
- A PDF that already carries a signature is only added to, never rewritten, so earlier signatures stay valid. Such a file gets no Certificate of Completion page.
- Whether others trust the signature depends on who issued your certificate. For example, a Philippine PNPKI certificate comes from DICT, and Adobe does not trust its root until the reader adds it.
- The **Verify** tab checks each signature using only the file and this computer.

**Not yet tested:** Adobe Acrobat Reader, a certificate from a public authority, and a physical USB token. Testing used a throwaway certificate authority, with OpenSSL as a second check. Revocation uses CRLs only (no OCSP), so B-LT needs an issuer that publishes a CRL.

### Honest limits

- **The seal alone is not a digital signature others can check.** It proves that the PDF has not changed since Signy sealed it, and that this installation's key sealed it. For that, sign with your own certificate (see Digital signatures). No app can make a signature "qualified" in law, so check the legal requirements for your use.
- **Signing keys are stored unencrypted** in your Windows app data folder. Anyone with access to your account can use them.
- **Fonts.** Signy draws text in PDFs, the Certificate of Completion and typed signatures with a bundled Noto font family. It picks a font one character at a time: Noto Sans for Latin, Vietnamese, Greek and Cyrillic, then Arabic, Hebrew, Thai, Devanagari, Simplified and Traditional Chinese, Japanese, Korean, Symbols 2 and Emoji. Right-to-left text is reordered, and Arabic letters join, using real shaping. Signy never substitutes a system font or a placeholder. A character that no bundled font has stops signing with an error that names it.
- Only the glyphs a document uses are embedded, so a Japanese name adds a few kilobytes, not the full CJK font. The bundled fonts add about 36 MB to the program.
- Typed signatures are drawn in Rust with the same fonts, so the preview matches the signed PDF.
- Password-protected PDFs are not supported.

## Quick start

Download Signy from the [Releases page](https://github.com/znraznra/signy/releases). You need 64-bit Windows 10 or 11 with WebView2, which ships with Windows 11.

- **Installer** (`.msi`): installs Signy and adds a Start menu entry.
- **Portable** (`.zip`): unzip it anywhere and run `signy.exe`.

The downloads are not code-signed yet, so Windows may warn you the first time. What changed in each version is in the [changelog](CHANGELOG.md).

To build from source instead, see [Building for development](#building-for-development).

- **Uninstall.** Remove it in Windows Settings, or delete the portable folder. Your data stays in `%APPDATA%\dev.signy.app` until you delete that folder too. Deleting it also removes your signing key.

### Where things are stored

Everything lives under `%APPDATA%\dev.signy.app`:

- `signatures\` holds signature images and `index.json` (names, kinds, defaults and use counts).
- `templates\` holds saved field layouts.
- `keys\seal.key` holds the local sealing key, created on first use.

Signed output goes to the folder you choose, as one PDF with its seal inside. Files signed by earlier builds have a `<name>_signed.pdf.seal.json` beside them, which Verify still reads.

## Keyboard shortcuts

These keys work while a document is open in Sign or Bulk sign.

| Key | What happens |
|---|---|
| Delete / Backspace | Remove the selected field |
| Escape | Leave the placement tool |

Delete and Backspace are ignored while the focus is in a text box, a text area or a drop-down list.

## Building for development

Requirements: a recent stable Rust toolchain, the Visual Studio C++ build tools, and WebView2 (already part of Windows 11).

Run the tests:

```powershell
cargo test --workspace
```

The digital signature levels that need a server have their own tests. With OpenSSL installed, make a throwaway certificate authority in an empty folder, serve it in one terminal, and run the tests in another:

```powershell
python crates/signy-core/tests/pki.py make C:\temp\signy-pki
```

```powershell
python crates/signy-core/tests/pki.py serve C:\temp\signy-pki
```

```powershell
$env:SIGNY_TEST_PKI = "C:\temp\signy-pki"; cargo test -p signy-core --test pades -- --include-ignored
```

Start the app:

```powershell
cargo run -p signy
```

To build an installer, install the Tauri CLI once, then build:

```powershell
cargo install tauri-cli --version "^2" --locked
```

```powershell
cargo tauri build
```

### Project layout

- `crates/signy-core` is the PDF engine: field placement, the certificate page, the seal, PAdES signatures, and CSV and batch planning. It is written in Rust, uses Windows for certificate cryptography, and has tests.
- `src-tauri` is the Tauri app: the signature library, templates, keys, and the commands the UI calls.
- `ui` is the front end, written as plain HTML, CSS and JavaScript with no build step. It uses the vendored pdf.js viewer. Typed signatures are drawn by the Rust side.

## Documentation

| | |
|---|---|
| [License](LICENSE) | The full GPL-3.0-or-later text |
| [pdf.js license](ui/vendor/PDFJS-LICENSE.txt) | Apache-2.0 licence for the vendored viewer |
| [Font license](crates/signy-core/assets/fonts/OFL.txt) | SIL Open Font License 1.1 for the bundled Noto fonts |

## Get involved

- **Test.** Try the app on real documents and note anything that breaks, especially fonts and PDFs that the current build does not handle.
- **Know the limits.** Read [Honest limits](#honest-limits) before you rely on a seal for a legal contract.

## Third-party software

- [pdf.js](https://github.com/mozilla/pdf.js) (Apache-2.0), in `ui/vendor`.
- Noto Sans, Noto Sans Arabic, Hebrew, Thai, Devanagari, SC, TC, JP, KR, Symbols 2 and Noto Emoji (SIL Open Font License 1.1), in `crates/signy-core/assets/fonts`. The Noto fonts are from the Noto Project.
- Rust crates and Tauri, each under their own license, which is stored in each crate's own package.

## License

Copyright (C) 2026 znraznra and the Signy contributors. Report problems at <https://github.com/znraznra/signy/issues>.

Signy is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version. Signy is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY. See [LICENSE](LICENSE) for the full text.
