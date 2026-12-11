# PDFium runtime

Bundled PDF engine for the PDF converter.

- Version: 161.0.8206.0 (`VERSION`)
- Source: https://github.com/bblanchon/pdfium-binaries/releases/latest/download/pdfium-win-x64.tgz
- Build date: 2026-12-10
- `pdfium.dll` SHA-256: `6cf559f7cfc9b780802a2416494b3b3043f67be8e09b08037a3b35e6a7002f8b`
- License: BSD-3-Clause (`PDFIUM-LICENSE.txt`); third-party notices are in `third-party-licenses/`.

`pdfium-render` loads this DLL at run time. The converter never downloads the
engine or any PDF resource.
