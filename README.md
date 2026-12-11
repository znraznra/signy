<p align="center">
  <!-- Placeholder icon until the real one is designed. -->
  <img src="src-tauri/icons/128x128.png" alt="Signy icon (placeholder)" width="128" height="128">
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

Signy places signature, initials, date, text and checkbox fields on a PDF, collects each signer's answers, and seals the result. Documents, signatures and keys stay on your computer, and Signy never sends anything over a network. The engine is in Rust, and the window is a Tauri 2 app that runs on WebView2.

> **Preview.** The window has been built and launched, but it has not yet been tested by hand on a wide range of PDFs. Try a few real documents before you use it for anything important.

## Features

- **Single.** Open one PDF, place fields, have each signer fill theirs, then *Sign and seal*.
- **Multiple.** Open several PDFs. Each has its own fields, and all of them are signed in one step by the same signers.
- **Batch.** Place fields once on a template, apply it to many PDFs, and optionally fill text and date fields from a CSV with one row per document.
- **Fields.** Signature, initials, date, text and checkbox fields, with a required flag, a default value, a signer assignment, and CSV column mapping for batch.
- **Multiple signers.** Add signers, assign each one fields, then capture each signer's signature in turn.
- **Templates.** Save field layouts by name and load them again.
- **Signature library.** Draw, type or upload a signature (PNG or JPEG, with optional white-background removal). Rename, set a default for each kind, or delete.
- **Frequent signatures.** Every use is counted. The most used signatures appear as quick-access chips while signing, in the batch panel, and at the top of the library.
- **Certificate of Completion.** An optional last page listing the document hash, the signers, the time, and every field value.
- **Tamper-evident seal.** A `.seal.json` file beside each output records the hashes and an Ed25519 signature. The **Verify** tab checks it.

Envelope status, reminders, email delivery, remote signing links, identity checks (SMS, ID scan) and payments are **not included**. They need a server or a network, and Signy is local by design.

### Private by default

Documents, signatures and keys stay on your computer. Signy does not send anything over a network.

### Honest limits

- **The seal is not a qualified or PAdES digital signature.** It proves that the PDF has not changed since Signy sealed it, and that this installation's key sealed it. Check the legal requirements for your use before you rely on it for a contract that needs a qualified electronic signature.
- **Signing keys are stored unencrypted** in your Windows app data folder. Anyone with access to your account can use them.
- **Fonts.** Signy draws text in PDFs, the Certificate of Completion and typed signatures with a bundled Noto font family. It picks a font one character at a time: Noto Sans for Latin, Vietnamese, Greek and Cyrillic, then Arabic, Hebrew, Thai, Devanagari, Simplified and Traditional Chinese, Japanese, Korean, Symbols 2 and Emoji. Right-to-left text is reordered, and Arabic letters join, using real shaping. Signy never substitutes a system font or a placeholder. A character that no bundled font has stops signing with an error that names it.
- Only the glyphs a document uses are embedded, so a Japanese name adds a few kilobytes, not the full CJK font. The bundled fonts add about 36 MB to the program.
- Typed signatures are drawn in Rust with the same fonts, so the preview matches the signed PDF.
- Password-protected PDFs are not supported.

## Quick start

You need Windows 11 with WebView2, which ships with Windows 11. To run the portable build, extract the zip and start the program:

```powershell
Expand-Archive dist\Signy-0.1.0-portable.zip -DestinationPath dist\extracted
```

```powershell
.\dist\extracted\Signy-portable\signy.exe
```

To build from source instead, see [Building for development](#building-for-development).

- **Uninstall.** Delete the portable folder. Your data stays in `%APPDATA%\dev.signy.app` until you delete that folder too. Deleting it also removes your signing key.

### Where things are stored

Everything lives under `%APPDATA%\dev.signy.app`:

- `signatures\` holds signature images and `index.json` (names, kinds, defaults and use counts).
- `templates\` holds saved field layouts.
- `keys\seal.key` holds the local sealing key, created on first use.

Signed output goes to the folder you choose. Each signed PDF gets a `<name>_signed.pdf.seal.json` file beside it.

## Keyboard shortcuts

These keys work while a document is open in Single, Multiple or Batch mode.

| Key | What happens |
|---|---|
| Delete / Backspace | Remove the selected field |
| Escape | Leave the placement tool |

The keys are ignored while the focus is in a text box, a text area or a drop-down list.

## Building for development

Requirements: a recent stable Rust toolchain, the Visual Studio C++ build tools, and WebView2 (already part of Windows 11).

Run the tests:

```powershell
cargo test --workspace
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

- `crates/signy-core` is the PDF engine: field placement, the certificate page, the seal, and CSV and batch planning. It is pure Rust and has tests.
- `src-tauri` is the Tauri app: the signature library, templates, keys, and the commands the UI calls.
- `ui` is the front end, written as plain HTML, CSS and JavaScript with no build step. It uses the vendored pdf.js viewer. Typed signatures are drawn by the Rust side.

## Documentation

| | |
|---|---|
| [Portable build notes](dist/Signy-portable/README.md) | What ships in the portable zip |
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
