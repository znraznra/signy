# Changelog

## 0.1.1 (preview), 11 December 2026

An update that makes Signy easier to use.

### What changed

**Easier signing**

- **Drag and drop.** Drop PDFs or a folder onto the window. You can also drop a CSV spreadsheet in Bulk sign, a signature image in Signatures, or a signed PDF in Verify.
- **Two signing screens instead of three.** **Sign** replaces Single and Multiple. **Batch** is now **Bulk sign**.
- **No separate template PDF in Bulk sign.** Add your documents and place the fields on any one of them.
- **Simpler templates.** Save your fields under a name, then click the name to use them again. You can now delete templates too.

**Easier to fix mistakes**

- A field tool stays on while you place several fields. Press **Done** or Esc to stop.
- Every field on the page has an **×** to remove it.
- You can remove a signature or initials you added, any time before you sign.

**Also**

- Only one copy of Signy runs at a time. Opening it again brings the open window to the front.

### Downloads

| File | Choose it if |
|---|---|
| `Signy_0.1.1_x64_en-US.msi` | You want Signy installed, with a Start menu entry. |
| `Signy-0.1.1-portable.zip` | You want to unzip it and run `signy.exe` without installing. |

You need 64-bit Windows 10 or 11. The downloads are not code-signed yet, so Windows may show "Windows protected your PC". If you trust this page, choose **More info**, then **Run anyway**.

Close Signy before you update. Your signatures and templates are kept.

This is still a preview, and the limits listed for [0.1.0](https://github.com/znraznra/signy/releases/tag/v0.1.0) still apply.

## 0.1.0 (preview), 11 December 2026

The first public release of Signy, a Windows app for signing PDFs on your own computer. Your documents are never uploaded.

This is a preview. Try it on copies of a few documents before you rely on it.

### Downloads

| File | Choose it if |
|---|---|
| `Signy_0.1.0_x64_en-US.msi` | You want Signy installed, with a Start menu entry. |
| `Signy-0.1.0-portable.zip` | You want to unzip it and run `signy.exe` without installing. |

You need 64-bit Windows 10 or 11. Windows 11 already has the WebView2 component Signy uses.

The downloads are not code-signed yet, so Windows may show "Windows protected your PC". If you trust this page, choose **More info**, then **Run anyway**.

### What you can do with it

- **Sign one PDF, several, or a whole batch.** For a batch, place the fields once and fill in names or dates from a spreadsheet (CSV).
- **Place fields** for signatures, initials, dates, text and checkboxes, and give each one to a signer.
- **Keep your signatures.** Draw, type or upload them, and reuse the ones you use most.
- **Save layouts** as templates.
- **Add a Certificate of Completion** page listing who signed and when.
- **Check a signed PDF** later in the **Verify** tab.
- **Write in many languages**, including Chinese, Japanese, Korean, Arabic, Hebrew, Thai and Hindi.

### New since the earlier preview builds

**Digital signatures with your own certificate (PAdES)**

- Sign with a certificate file (`.p12` or `.pfx`), a Windows certificate or a USB token. This is a signature other PDF programs can check.
- Signy asks for your certificate password every time and never saves it.
- You can add a trusted timestamp and the data needed to check the signature years later. These options use the internet, and only a fingerprint of the signature is sent, never your document.
- Signing a PDF that is already signed keeps the earlier signatures valid.
- **Verify** now shows each digital signature: whether the content is intact, who signed, and whether this computer trusts them.

**One file instead of two**

- The seal is now inside the signed PDF, so there is no more `.seal.json` file beside it. You can rename or move the PDF and still verify it.
- Files you signed earlier still verify, as long as their `.json` file stays beside them.

**Fixes**

- Fields, signature picking, templates and batch signing now respond as they should.
- **Show on page** jumps to the right field and highlights it.
- You can see your signature and text on the page before you sign.
- Fields land correctly on cropped pages.

**Also new**

- A new wax seal app icon.
- An **About** window with the version, credits and licences, and a link to report problems.

### Know the limits

- Signy's own seal shows that a file has not changed. It does not prove who you are. For that, sign with your own certificate.
- No app can make a signature "qualified" in law. Check what your document requires.
- Digital signatures have **not yet been tested** in Adobe Acrobat Reader, with a certificate from a public authority, or with a physical USB token.
- PDFs that need a password to open are not supported.

Found a problem? [Open an issue](https://github.com/znraznra/signy/issues). Issues are public, so don't attach real documents, signatures or certificates.
