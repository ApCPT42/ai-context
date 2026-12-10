# AI Context — Product Requirements Document & Coding Agent Handoff

**Status:** Proposed / ready for implementation planning  
**Target:** Windows desktop (x64 first)  
**Repository:** `ai-context`  
**Product:** AI Context (working name)  
**Revision:** 1.1 — 2026-12-10 (revisi: user bebas memilih direktori input dan output)  
**Document language:** Indonesian; identifiers, API contracts, and code in English.

## 1. Mandat untuk coding agent

Bangun satu aplikasi desktop Windows yang menyatukan dua mini project: **File Conversion 4LLM** dan **SQL Query Exporter**. Aplikasi utama harus dibangun menggunakan Rust dengan Tauri 2. Gunakan pendekatan **hybrid Rust-first, Python-assisted**: Rust menjadi application core dan engine konversi utama; Python digunakan untuk mempertahankan SQL exporter existing serta fallback konversi yang terbukti diperlukan.

Dokumen ini merupakan PRD dan handoff desain, bukan bukti bahwa arsitektur telah diimplementasikan atau di-benchmark. Keputusan library yang bersifat kandidat harus divalidasi melalui proof of concept (PoC), terutama kompatibilitas format, akurasi ekstraksi, keamanan, lisensi, dan packaging Windows.

### Aturan kerja wajib

- **DILARANG mengakses drive E:** termasuk membaca, menulis, listing, glob, scanning, discovery, mengikuti symlink/junction, mengakses target shortcut, atau menjalankan command yang dapat menyentuh drive tersebut. Jangan enumerate seluruh drive. Batasi pekerjaan ke repository yang diizinkan dan direktori build/toolchain yang relevan; validasi juga canonical path/reparse point sebelum akses. Jika suatu dependency atau input menunjuk ke lokasi terlarang, hentikan operasi tersebut dan laporkan, tanpa mencoba membaca target. Jangan melonggarkan aturan ini.
- Batas drive E: di atas hanya untuk coding agent dan pengujian yang dijalankannya. Batas itu bukan batas aplikasi: aplikasi desktop wajib mengizinkan user memilih file dan folder di drive mana pun (lihat APP-11).
- Inspect repository dari working directory yang diberikan, bukan dari lokasi yang ditebak. Periksa `git status`, branch, dan panduan repository (`AGENTS.md`, README, dan aturan lain yang tersedia). Jangan menghapus atau menimpa perubahan pengguna. Buat branch kerja sesuai konvensi repo; jangan push atau merge tanpa instruksi.
- Pertahankan CLI SQL exporter yang sekarang tetap berfungsi. Tidak perlu rewrite seluruh exporter ke Rust untuk MVP.
- Jangan membuat koneksi database production, melakukan DDL/DML, atau menggunakan credential asli untuk testing tanpa persetujuan. Gunakan SQLite dan fixture sintetis sebagai baseline.
- Tidak boleh ada upload data, telemetri, LLM API, atau cloud processing secara default. Jangan memasukkan secrets, hasil query nyata, atau dokumen internal ke Git/CI/log.
- Implementasi bertahap, dengan checkpoint test dan ringkasan perubahan setiap milestone. Jangan menganggap fitur tersedia hanya karena dependency berhasil dipasang.

## 2. Konteks repository dan baseline

Struktur yang ditunjukkan pengguna:

```text
ai-context/
├── .freebuff/
├── .git/
├── file-conversion-4LLM/   # masih kosong; greenfield
└── sql-query-exporter/     # mini project Python existing
```

Jangan mengubah `.freebuff/` atau riwayat Git tanpa kebutuhan eksplisit. Nama folder di atas adalah referensi dari screenshot, bukan hasil inspeksi repo lokal.

### 2.1 Source yang tersedia saat PRD dibuat

- `export_query(2).py`: source exporter terbaru yang dilampirkan (383 baris pada representasi file).
- `run(1).bat`: launcher Windows existing.
- `README(4).md`: dokumentasi existing.
- Screenshot struktur repository.
- Konfirmasi pengguna: `file-conversion-4LLM` belum memiliki isi.

Agent harus mencocokkan nama file aktual pada repo dengan lampiran tersebut. File bernama dengan suffix `(2)` / `(1)` / `(4)` adalah nama lampiran, bukan nama target repository. Jangan menganggap file `.env.example`, `requirements.txt`, atau `query.txt` memiliki isi tertentu sebelum membaca versi repo yang diizinkan. Ketiganya dirujuk oleh launcher/dokumentasi.

### 2.2 Baseline SQL exporter

| Bagian | Perilaku existing yang harus dipertahankan |
|---|---|
| Launcher | `run.bat` membuat `.venv` bila belum tersedia, cek Python >= 3.11, instal `requirements.txt` bila marker `.venv/ready` belum ada, salin `.env.example` bila `.env` belum ada, lalu jalankan script. |
| Koneksi | SQLAlchemy; `DATABASE_URL` dari `.env`; Oracle Thick Mode jika driver `oracle+oracledb` dan `ORACLE_CLIENT_DIR` diisi. `hide_parameters=True`. |
| Input | `query.txt` UTF-8/BOM; normalisasi line ending; satu trailing semicolon dihapus; pemeriksaan prefix SELECT/WITH. Pemeriksaan prefix bukan batas keamanan. |
| Export CSV | UTF-8 BOM (`utf-8-sig`), delimiter koma, double quote, minimal quoting, CRLF, header, NULL menjadi field kosong. |
| Export XLSX | XlsxWriter `constant_memory=True`, sheet `Hasil Query` dengan header/freeze pane dan sheet `Query` berisi SQL; penanganan batas Excel; string ditulis eksplisit, bukan formula. |
| Export JSON | Array objek, key nama kolom harus unik; UTF-8, NULL menjadi null, nilai non-finite diubah ke string; Decimal disimpan string kecuali konversi Excel yang aman menurut kebijakan existing. |
| Serialisasi | Date/time ISO 8601; binary diberi prefix `base64:`; nested list/dict diserialisasi sesuai format. Verifikasi LOB Oracle secara khusus karena belum terbukti ditangani sempurna. |
| Streaming | `yield_per=1000`; opsi `EXPORT_PROGRESS=stream`; mode percentage membuffer baris dalam `SpooledTemporaryFile` 8 MiB lalu spill ke disk. |
| Progress | Fase query, fetch, export; count baris dan runtime; persentase baru akurat saat total diketahui. |
| Publish | Temporary directory di output; file final dipublikasikan setelah sukses tanpa overwrite; cleanup pada kegagalan normal. |
| Runtime | Dari pemanggilan query setelah koneksi terbuka sampai output berhasil dipublikasikan, bukan sejak user membuka aplikasi. |

Rujukan source: `export_query.py` fungsi `make_engine`, `export_value`, `cell_value`, `excel_value`, `buffer_rows`, `query_cell_texts`, `write_excel`, `write_csv`, `write_json`, `main`. README lama menyebut satu sheet Excel; source aktual menghasilkan dua. Perbaiki dokumentasi mengikuti source.

**Known gaps:** validasi SELECT/WITH terlalu dangkal untuk security; Decimal dapat kehilangan presisi pada tahap fetch jika driver memberikan float; LOB, cancellation, memory, crash recovery, dan pembatasan akses perlu diuji. CSV tidak membedakan NULL dan string kosong; jangan mengubah default diam-diam. CSV yang dibuka di spreadsheet juga dapat memicu formula injection; sediakan opsi spreadsheet-safe terpisah bila perlu, tanpa mengubah nilai default untuk AI.

## 3. Tujuan produk, ruang lingkup, dan non-goals

### 3.1 Tujuan

1. Satu aplikasi desktop yang dapat diluncurkan lewat `AI Context.exe`, dengan dua menu utama dan proses sepenuhnya lokal untuk konversi.
2. Konversi dokumen menjadi paket konteks AI yang efisien, lengkap, dan dapat ditelusuri ke sumber.
3. Menjalankan query database read-only dan mengekspor hasil besar secara hemat memori, menjaga presisi dan struktur data.
4. Reuse business logic existing dan menjaga kompatibilitas Oracle 11g Release 2 (11.2) sebagai kebutuhan utama.
5. Tidak mewajibkan user mengaktifkan `.venv`, menjalankan Vite, terminal, HTTP backend, atau Windows Service.
6. UI responsif, progress nyata, cancellation, error yang actionable, dan output yang tidak menimpa file existing.
7. User bebas memilih file input dan folder output di direktori mana pun, di drive mana pun. Aplikasi tidak mengunci ke folder tertentu.

### 3.2 Prioritas

- P0/MVP: desktop shell, dua menu, exporter CSV/XLSX/JSON, koneksi SQLite dan Oracle 11.2 (uji integrasi hanya pada lingkungan yang diizinkan), conversion dasar PDF/DOCX/PPTX/HTML/XLSX/XLS/XML/RTF/ODT sesuai hasil PoC, manifest, local processing, single installer.
- P1: dukungan legacy DOC yang tervalidasi, gambar/chart kompleks, OCR, advanced fallbacks, batch history, JSONL, Parquet, database tambahan, portable package.
- P2: rendering lebih lengkap, advanced extraction, optimisasi berdasarkan benchmark, migrasi modul Python ke Rust jika parity dan manfaat terbukti.

MVP boleh memiliki status `partial` / `unsupported` per format atau komponen bila PoC belum memenuhi akurasi. Jangan menyebut format didukung penuh apabila output masih kehilangan konten tanpa warning. Legacy DOC, OCR scan, serta native Office chart rendering adalah kandidat paling berisiko dan tidak boleh dijanjikan sebagai complete extraction sebelum diuji.

### 3.3 Non-goals

- Tidak ada server web/API lokal yang harus dijalankan; tidak perlu Django, FastAPI, Flask, Docker, Redis, RabbitMQ, atau database server baru.
- Tidak membangun general-purpose SQL IDE, database admin tool, query writer AI, autonomous database agent, atau DDL/DML executor.
- Tidak menjamin lossless conversion terhadap semua format; original tetap utuh dan dapat dijadikan sumber kebenaran.
- Tidak mengirim dokumen/query ke layanan eksternal. Tidak ada auto-upload ke LLM.
- Tidak menargetkan macOS/Linux, single physical EXE, atau pure Rust sebagai syarat MVP. Satu installer dan satu entry point adalah definisi standalone yang diinginkan.

## 4. Keputusan arsitektur

### 4.1 Opsi yang dipertimbangkan

| Opsi | Kelebihan | Kekurangan | Keputusan |
|---|---|---|---|
| Pure Rust | Native, deployment lebih sederhana bila dependency mendukung, kontrol resource | Rewrite exporter, risiko Oracle/decimal, document ecosystem perlu validasi | Kandidat jangka panjang, bukan MVP |
| Pure Python + PySide6 | Reuse cepat, ekosistem document matang | Bukan fondasi Rust yang diinginkan | Alternatif jika Tauri mengalami blocker besar |
| Tauri + Rust + Python sidecar | Reuse exporter, UI modern, Rust conversion core, isolasi worker | Build/packaging lintas runtime lebih kompleks | **Dipilih** |
| Electron + Python | Familiar web UI | Runtime Chromium tambahan, bukan Rust-first | Tidak dipilih |
| PyO3 embedded Python | Integrasi langsung | Pengelolaan interpreter dan native dependencies lebih kompleks | Tidak dipilih untuk MVP |

Tidak mengklaim Rust selalu lebih cepat; driver/database, parsing library native, disk I/O, OCR, dan layout model sering menjadi bottleneck.

### 4.2 Component diagram

```mermaid
flowchart TD
  U[Windows user] --> UI[Vue 3 + TypeScript UI / WebView2]
  UI <-->|Tauri IPC commands + channels| CORE[Tauri / Rust application core]
  CORE --> TASK[Task manager + cancellation + limits]
  CORE --> CFG[Settings / credential store / history]
  TASK --> RC[Rust conversion engine]
  TASK <-->|stdin request / stdout JSONL events| SQL[Python SQL worker on demand]
  TASK <-->|stdin request / stdout JSONL events| DOC[Optional document worker on demand]
  RC --> OUT[Local staged outputs + manifest]
  DOC --> OUT
  SQL --> OUT
  SQL --> DB[(Authorized database)]
```

Frontend tidak memiliki akses filesystem atau database secara bebas. Semua operasi privileged melewati command Rust yang tervalidasi. Tidak ada port HTTP lokal yang dibuka. Untuk parser native berisiko tinggi atau pekerjaan yang tidak dapat dibatalkan secara kooperatif, pertimbangkan child process Rust tersendiri (bukan service) sehingga crash dapat diisolasi dari UI.

### 4.3 Tanggung jawab

| Layer | Tanggung jawab |
|---|---|
| Vue | UI, routing, forms, editor, status, user confirmation, display bounded previews |
| Rust core | Validasi path (keamanan dan bentuk path, bukan pembatasan direktori), task lifecycle, dispatch, config, credential access, process lifecycle, progress bridge, publish output, local history, security boundaries |
| Rust converter | File detection, extraction, normalized intermediate representation, CSV/JSON/MD/image output, metadata, warnings |
| Python SQL worker | SQLAlchemy, driver setup, query execution, fetching, serialization, staging export, cancellation hooks |
| Optional Python doc worker | Fallback complex layouts/OCR/Office extraction berdasarkan capability yang teruji |
| Installer | Bundle release UI, binary, worker runtimes, approved models/resources; prerequisite detection; offline option |

## 5. Technology stack dan kebijakan dependency

Gunakan stable versions yang kompatibel saat implementasi, bukan versi yang ditebak dari PRD. Lock `Cargo.lock`, package manager lockfile, dan Python requirements/lock. Verifikasi build Windows x64 serta dependency transitive dan lisensinya.

| Area | Pilihan awal | Status / alasan |
|---|---|---|
| Desktop | Tauri 2, WebView2 | Dipilih; UI static production, IPC native |
| Frontend | Vue 3, TypeScript, Vite | Dipilih; Vite hanya development/build |
| UI | Tailwind CSS, shadcn-vue, Lucide | Kandidat; jangan menambah library jika tidak perlu |
| State | Pinia | Kandidat bila state lintas menu cukup kompleks |
| SQL editor | Monaco Editor (bundled local), CodeMirror 6 alternatif | PoC ukuran/startup; tanpa CDN |
| Async / jobs | Tokio, bounded semaphore, `spawn_blocking`; Rayon jika diperlukan | Jangan blok async UI/IPC; hindari thread oversubscription |
| Rust document engine | Kreuzberg | PoC utama; jangan asumsi semua format dan images/layout didukung sama |
| Excel | Calamine + `zip` + `quick-xml` | Calamine untuk cell/formula, XML untuk relasi chart/image; bukan renderer |
| Other parsing/output | `csv`, `serde`, `serde_json`, `quick-xml`, `html-to-markdown-rs`, `image` | Validasi crate/API; pilih minimal set |
| Local state | `rusqlite` / SQLite, `keyring` dengan backend Windows yang teruji | History/settings nonsecret + credential OS |
| Utility | `tracing`, `uuid`, `sha2`, `tempfile` | Logging redacted, ID, provenance, staging |
| SQL Python | Existing SQLAlchemy, python-oracledb, XlsxWriter, python-dotenv | Reuse; dependency driver tambahan sesuai scope |
| Fallback Python | Docling, openpyxl, MarkItDown bila dibutuhkan | Optional; tambah hanya untuk gap yang terbukti |
| Other fallback | Pandoc, LibreOffice, Microsoft Office COM (`pywin32`) | Optional; legacy conversion/rendering; jangan otomatis menjalankan macro |
| PDF fallback | PyMuPDF / PyMuPDF4LLM atau alternatif berlisensi sesuai | Evaluasi API aktual dan AGPL/commercial license sebelum bundling |
| OCR | OCR engine/model lokal yang tervalidasi, termasuk Tesseract bila sesuai | Optional; language pack Indonesia/English, jangan auto-download |
| Parquet | PyArrow (P1) | Optional; typed schema dan decimal precision |
| Packaging | PyInstaller `onedir` + Tauri NSIS installer | Dipilih; worker dependencies harus ikut dibundel |
| Build CI | GitHub Actions Windows runner, PowerShell scripts | Synthetic test fixtures only, jangan akses jaringan DB internal |

Rujukan teknis untuk agent saat PoC: [Tauri v2 sidecars](https://v2.tauri.app/develop/sidecar/), [Tauri Windows installer](https://v2.tauri.app/distribute/windows-installer/), [Tauri IPC](https://v2.tauri.app/develop/calling-rust/), [python-oracledb docs](https://python-oracledb.readthedocs.io/), [Kreuzberg docs](https://docs.kreuzberg.dev/), [Calamine crate](https://crates.io/crates/calamine), [PyInstaller docs](https://pyinstaller.org/), [Docling docs](https://docling-project.github.io/docling/). Ini adalah pointer dokumentasi, bukan hasil verifikasi versi pada tanggal PRD.

## 6. UX dan requirement umum

Aplikasi memiliki tepat dua menu utama pada sidebar: **File Conversion 4LLM** dan **SQL Query Exporter**. Overview, History, Settings dapat hadir sebagai navigasi pendukung, bukan mini project ketiga. Pilihan bahasa UI awal Indonesia/English yang konsisten; nama menu tetap seperti di atas. Dark/light theme opsional.

| ID | Requirement |
|---|---|
| APP-01 | Launch satu executable utama; tidak membutuhkan terminal atau dev server. |
| APP-02 | Kedua menu dapat dibuka tanpa menjalankan engine/worker sampai user memulai task. |
| APP-03 | File/folder picker dan drag-and-drop; pilihan eksplisit input/output; semua direktori di semua drive dapat dipilih; tidak ada scanning drive otomatis. |
| APP-04 | Task progress, elapsed time, status, cancellation, warnings, dan hasil yang dapat dibuka. |
| APP-05 | UI tetap responsif saat query/OCR/conversion berlangsung; batasi parallel jobs dan preview. |
| APP-06 | Error tidak menampilkan password, DSN rahasia, query payload sensitif, atau stack trace mentah ke user. |
| APP-07 | Settings per-user, optional history metadata, pilihan hapus history; jangan simpan query/data mentah secara default. |
| APP-08 | File original tidak diubah, file output tidak overwrite, cleanup partial output. Tidak ada daftar folder yang diizinkan; lokasi output mana pun yang dipilih user diterima. |
| APP-09 | Tutup aplikasi saat task aktif meminta pilihan cancel atau tetap terbuka; tidak meninggalkan worker/service orphan. |
| APP-10 | Capability diagnostics: WebView2, Oracle client, optional converters/OCR; fitur yang tidak tersedia diberi alasan dan alternatif. |
| APP-11 | User bebas mengunggah (memilih input) dan mengunduh (memilih output) file dari/di direktori mana pun, termasuk drive selain C:. Aplikasi tidak memblokir drive atau folder tertentu. Yang divalidasi hanya bahwa path dipilih user dan tidak menunjuk ke lokasi yang tidak dapat ditulis. |

## 7. Modul File Conversion 4LLM (greenfield)

### 7.1 Functional scope

- Pilih satu atau beberapa file, atau folder yang eksplisit dipilih user (rekursi opt-in dengan limits). Deteksi ekstensi dan signature/MIME; tolak mismatch yang berisiko, tidak mengeksekusi embedded code.
- Mode `fast` (text/tables ringan), `smart` (default; content-aware, gambar/metadata yang relevan, fallback bila ada), `complete` (deep extraction, OCR bila diperlukan, visual rendering jika tersedia). Semua mode wajib menulis warning atas informasi yang tidak diekstrak; fast bukan izin silent data loss.
- Opsi: extract images, chart data/visuals, formulas, metadata, OCR when needed, output folder, preserve page/slide/sheet references, optional layout render. Jangan membuat output kosong yang tidak diperlukan.
- Setiap input menjadi paket output unik. Batch menampilkan per-file success/partial/failed, total files dan progress. Kegagalan satu file tidak menggagalkan seluruh batch kecuali kondisi fatal.
- Estimasi ukuran input/output, jumlah file, optional token estimation dengan tokenizer yang dinyatakan; bukan klaim pasti token yang ditagihkan oleh suatu provider.

### 7.2 Format routing matrix

| Input | Primary candidate | Fallback candidate | Output utama | Output jika diperlukan |
|---|---|---|---|---|
| PDF | Kreuzberg / PDFium backend | Docling, approved PyMuPDF | MD | CSV tabel, images, page metadata, OCR text |
| DOCX | Kreuzberg | Pandoc / Docling | MD | Images, table CSV, notes |
| DOC | Engine yang terbukti membaca legacy DOC | LibreOffice headless ke DOCX/HTML, kemudian extract | MD | Images, tables; partial warning bila ada gap |
| PPTX | Kreuzberg | Docling / Office rendering | MD per slide | Images, tables, chart JSON, speaker notes, slide preview |
| HTML / HTM | html-to-markdown-rs + parser | Optional document engine | MD, atau CSV untuk report tabular | Images, table CSV, link refs |
| XLSX | Calamine + OOXML parsing | openpyxl / Excel COM / LibreOffice | CSV per sheet/region | MD, chart JSON/PNG, formulas, images, metadata |
| XLS | Calamine | Legacy-aware fallback / Excel COM | CSV per sheet | JSON, images/visuals jika dapat diekstrak |
| XML | quick-xml | — | JSON / CSV jika tabular | Preserve schema/namespaces/attributes/order sesuai kebutuhan |
| RTF | Kreuzberg | Pandoc / LibreOffice | MD | Images bila tersedia |
| ODT | Kreuzberg | Pandoc | MD | Images, tables |
| TXT / MD / SQL / JSON / CSV | Native text / serde / csv | — | Passthrough atau explicit normalization | JSON tabular -> CSV hanya jika sesuai, tanpa hilang semantik |
| PNG/JPG (optional P1) | Local OCR | Approved fallback | MD/TXT + image ref | OCR provenance |

Pemilihan engine belum final: ukur reading order, tabel, visual, license, packaging, dan crash behavior. Tidak menggunakan OCR untuk PDF native yang sudah terextract dengan baik kecuali user meminta. Jangan mengekstrak HTML external URLs/remote images atau XML external entities secara otomatis. Untuk XML mixed content, namespace, repeated elements dan order, gunakan representasi loss-aware atau simpan XML asli sebagai referensi; JSON konversi generik tidak selalu setara.

### 7.3 Excel content-aware requirements (penting)

CSV saja tidak cukup. Deteksi workbook components dan simpan sesuai kebutuhan.

| Komponen | Requirement output |
|---|---|
| Cells | CSV per sheet atau logical table region; preserve row/column mapping; jangan asumsi baris pertama selalu header. |
| Typed values | Schema/metadata untuk text, dates, booleans, error cells, numeric values, blank vs missing; pertahankan leading zeros dan date system. |
| Display formats | Simpan format penting (mis. kode `00001`, currency, %, date), bedakan raw value dan formatted display; jangan mengarang nilai. |
| Formulas | JSON berisi sheet/cell/formula, cached value bila tersedia, status cache; jangan menghitung ulang secara diam-diam. |
| Images | Ekstrak embedded bytes (PNG/JPG atau original), relasi worksheet, cell anchor/range jika tersedia; bukan sekadar semua media tanpa mapping. |
| Charts | JSON jenis/title/series/category/range/unit dan cached values bila ada; referensi ke CSV untuk menghindari duplikasi. |
| Chart rendering | Optional PNG asli via Excel COM bila tersedia atau rendering alternatif; tandai `original_render` vs `reconstructed`; jangan menjanjikan calamine dapat merender chart. |
| Merged cells | Simpan merge ranges dan anchor; jangan fill-down atau unmerge tanpa mode eksplisit. |
| Hidden content | Simpan status sheet/row/column hidden; sertakan sesuai opsi user, jangan diam-diam membuang data. |
| Comments / links | JSON/MD dengan cell reference; tidak mengikuti URL. |
| Pivot / conditional formatting / shapes | Preserve definisi/metadata yang dapat dibaca; gunakan preview jika dibutuhkan; warning bila tidak didukung. |
| Legacy XLS | Cell extraction baseline; chart/image/metadata compatibility diverifikasi terpisah. |

Workbook exporter dari modul SQL memiliki sheet `Hasil Query` dan `Query`. Saat diproses modul converter, kedua sheet wajib dapat dikenali; SQL source sebaiknya juga diekstrak sebagai `.sql` opsional tanpa mengeksekusinya.

### 7.4 Output package contract

```text
<chosen-output>/<source-stem>__<unique-id>/
├── README.md                  # entry point singkat untuk manusia/AI
├── manifest.json              # wajib
├── content.md                 # bila ada narrative text
├── tables/                    # CSV per table / worksheet
├── images/                    # original images atau derivatives
├── charts/                    # chart JSON + optional rendering
├── metadata/                  # formulas, schema, comments, anchors, etc.
└── layout/                    # optional rendered pages/slides/sheets
```

Gunakan path relatif, aman dan unik (sanitized Windows names, Unicode, collision handling). Folder yang tidak dibutuhkan tidak dibuat. Original tetap di lokasi semula; tidak perlu disalin ke paket output kecuali user memilih. Gambar diberi reference di Markdown dan manifest, bukan di-embed base64 besar secara default. Manifest tidak perlu memuat absolute source path secara default untuk menjaga privasi.

Contoh schema manifest v1 (illustrative):

```json
{
  "schema_version": 1,
  "task_id": "a1b2c3",
  "source": {
    "name": "Laporan_Premi.xlsx",
    "format": "xlsx",
    "sha256": "<computed-sha256>"
  },
  "status": "partial",
  "mode": "smart",
  "engines": [{"name": "calamine", "version": "<resolved-version>"}],
  "artifacts": [
    {"kind": "table", "path": "tables/Premium.csv", "location": {"sheet": "Premium", "range": "A1:B6"}},
    {"kind": "chart_metadata", "path": "charts/chart_01.json", "location": {"sheet": "Premium", "anchor": "D2"}}
  ],
  "warnings": [
    {"code": "CHART_RENDER_UNAVAILABLE", "message": "Chart data extracted; original rendering unavailable."}
  ]
}
```

`success` berarti seluruh komponen yang diminta dan terdeteksi berhasil diekstrak sesuai capability; `partial` berarti usable output tetapi ada gap; `failed` berarti tidak ada hasil final yang layak. Capability detector sendiri dapat tidak mengenali semua objek; jangan mengklaim jaminan 100% fidelity. Catat juga engine/version, page/slide/sheet/table location, warnings, file counts dan elapsed time. README merujuk file aktual; jangan mengarang ringkasan semantik menggunakan LLM. Gunakan deterministic inventory.

### 7.5 Acceptance criteria converter

| ID | Acceptance |
|---|---|
| FC-01 | Batch native PDF/DOCX/PPTX/HTML valid menghasilkan MD dengan urutan dan heading/tables yang sesuai fixture. |
| FC-02 | XLSX dengan 2+ sheet menghasilkan output per sheet, preservasi angka/kode, formula/cache dan metadata sesuai fixture; images dan chart references tidak hilang diam-diam. |
| FC-03 | File scan/grafik/legacy yang tidak dapat diproses menghasilkan warning/capability reason yang eksplisit. |
| FC-04 | Manifest dapat diparse, semua artifact paths relatif dan valid, status mencerminkan warning, file sumber tidak berubah (hash compare). |
| FC-05 | Batch campuran melanjutkan file lain ketika satu input malformed. |
| FC-06 | Cancel tidak meninggalkan paket yang terlihat sukses; temporary data dibersihkan atau ditandai untuk recovery. |
| FC-07 | Tidak membuka URL/remote image, menjalankan macro, atau membaca path yang tidak dipilih user. Direktori mana pun boleh dipakai asalkan user memilihnya. |
| FC-08 | Offline conversion berjalan dengan model/resource yang sudah dibundel; jika belum tersedia, beri error actionable, bukan silent network download. |

## 8. Modul SQL Query Exporter (existing integration)

### 8.1 Functional requirements

| ID | Requirement |
|---|---|
| SQL-01 | Connection profiles dengan alias, database type, host/port, service name atau SID, username, credential reference, Oracle client dir (optional sesuai driver), connection test. Jangan mencatat password. |
| SQL-02 | SQL editor dengan syntax highlighting, import `.sql`/`.txt`, edit, clear, optional save query ke file yang dipilih user. Jangan menjalankan query saat file dibuka. |
| SQL-03 | Export satu query result set ke CSV/XLSX/JSON; format default CSV; JSONL dan Parquet P1. Gunakan writer existing sebagai baseline. |
| SQL-04 | Streaming default dengan bounded memory; tampilkan fase connect, execute, fetch/export, publish, completed. Saat row count tidak diketahui gunakan spinner/indeterminate + rows + runtime; jangan menampilkan persentase fiktif atau melakukan COUNT query tambahan secara default. |
| SQL-05 | Optional exact export-phase percentage melalui spool yang bounded, sesuai existing; tampilkan biaya disk jika diperlukan. |
| SQL-06 | Cancel/timeout melalui driver yang mendukung, rollback/close, kemudian terminate worker jika melewati grace period. Beri status jelas bila penghentian server-side belum dapat dipastikan. |
| SQL-07 | Output destination pilihan user di direktori mana pun; unique filename; staging pada volume yang sama; publish setelah success dan tidak overwrite. |
| SQL-08 | Optional bounded preview (opt-in, limit rows/bytes); jangan kirim seluruh result set ke frontend atau lewat JSONL event stream. |
| SQL-09 | Query dan export berjalan dengan least-privilege database account. Jangan bergantung pada regex SELECT/WITH sebagai jaminan read-only. |
| SQL-10 | Error database ditampilkan dengan pesan yang di-redact dan informasi actionable; jangan mencatat secret/SQL sensitif secara default. |
| SQL-11 | Pertahankan penggunaan CLI lama termasuk format output existing, atau buat compatibility wrapper dengan regression tests. |

### 8.2 Database compatibility

| Database | Driver / strategy | Prioritas |
|---|---|---|
| Oracle 11g Release 2 (11.2) | python-oracledb Thick Mode + Oracle Instant Client 19.x yang kompatibel; x64 matched | P0, utama |
| SQLite | SQLAlchemy + sqlite3, fixture lokal | P0, demo dan automated tests |
| Oracle modern | Thin/Thick sesuai versi server | P1, test eksplisit |
| PostgreSQL | SQLAlchemy + psycopg | P1 |
| MySQL | SQLAlchemy + PyMySQL | P1 |
| SQL Server | SQLAlchemy + pyodbc, ODBC driver yang sesuai | P1 |
| DuckDB | DuckDB driver/dialect yang tervalidasi | P2 |

Oracle 11.2 harus menggunakan kombinasi client/server yang didukung. Dokumentasi existing menyarankan Instant Client Basic 19; verifikasi actual server patch level, Oracle client bitness, OCI DLL, prerequisite VC runtime, driver support matrix, Service Name/SID dan connect timeout. Thick mode harus diinisialisasi sebelum koneksi pertama pada worker. Worker per task/profile menghindari konflik inisialisasi mode/client directory dalam proses yang sama. Jangan mengakses database production untuk verifikasi tanpa izin.

Gunakan connection settings terstruktur, `URL.create()` atau DSN API yang sesuai untuk menghindari masalah karakter password dan URL encoding. Credential disimpan pada Windows Credential Manager melalui backend yang teruji; jika gagal, user dapat memilih input password per session (tidak menulis plaintext otomatis). `.env` dapat diimpor secara eksplisit untuk migrasi, tetapi jangan menyalin secret ke logs atau repository. Path Oracle client dipilih user, tidak ditemukan melalui scan drive.

### 8.3 Data correctness dan backward compatibility

- Preserve column order dan nama header. JSON menolak duplicate aliases dengan pesan actionable. Untuk CSV/XLSX, duplicate header dipertahankan atau ditandai warning sesuai existing; jangan auto-rename tanpa konfirmasi.
- Oracle NUMBER/Decimal: jangan konversi ke `f64` secara umum. Pastikan driver/output type handler dapat memperoleh nilai presisi tepat; fixture harus mencakup NUMBER dengan >15 digit, scale, nilai negatif, zero dan very small/large decimals.
- CSV existing: UTF-8 BOM, comma, CRLF, quote minimal, `None -> empty field`; jangan mengubah semantik default. Opsi null marker/schema hanya jika user memilih. Spreadsheet-safe mode (P1) harus jelas mengubah representasi string berawalan formula dan tidak menjadi default AI data.
- XLSX: pertahankan `Hasil Query` dan `Query`; header, freeze pane, safe string writer, max 1,048,575 data rows plus header; max 16,384 columns, 32,767 UTF-16 units/cell dan query splitting mengikuti existing. Jangan truncate silent; tawarkan CSV/JSON atau future explicit multi-sheet splitting.
- JSON: array objek, Decimal sebagai string jika kebijakan existing; date/time ISO 8601; null sebagai `null`; binary sebagai `base64:`; jangan emit NaN/Infinity JSON yang tidak valid.
- LOB Oracle: implementasi eksplisit untuk CLOB/NCLOB/BLOB, batas ukuran dan policy untuk large value; preserve streaming/connection lifetime; error atau warning jika tidak dapat diekspor lengkap. Jangan menggunakan `str(lob)` sebagai isi LOB tanpa verifikasi.
- Cancellation/failed export: close cursors, connections, engine, file handles; cleanup staged files. No partial final file.
- Parquet P1: schema eksplisit dan types yang konsisten; decimal precision/scale harus tervalidasi. JSONL P1: satu record per line, maintain same null/decimal policy.

### 8.4 Read-only safety design

SQL validation mendeteksi multiple statements, unsupported statements, `SELECT FOR UPDATE`, SQL*Plus commands, dan query patterns yang berisiko bila dapat diidentifikasi dengan parser dialect-aware. Namun PL/SQL functions, database links, autonomous transactions, dan database-specific features dapat memiliki side effects. Validator hanya defense-in-depth.

Gunakan dedicated read-only database account, explicit object grants, tanpa privilege DML/DDL dan tanpa execute privileges berbahaya; jangan menyatakan SELECT selalu aman. Pertimbangkan transaksi read-only sesuai kemampuan driver/dialect sebagai lapisan tambahan, bukan pengganti grants. Untuk SQLite demo, gunakan read-only connection jika input adalah file user. Jangan otomatis menyediakan fitur elevated execution. Pengaturan timeout/resource limits mengikuti kebijakan database dan tidak mengubah schema.

### 8.5 Refactoring strategy

Pisahkan CLI I/O (`input`, `print`, path global) dari service functions; gunakan parameter terstruktur seperti `ExportRequest`, event sink, cancellation token dan output path. Pertahankan fungsi `make_engine`, `export_value`, `cell_value`, `excel_value`, `write_csv`, `write_excel`, `write_json` sejauh mungkin; ubah hanya untuk correctness, testability, cancellation dan GUI integration. Satu business logic untuk CLI dan GUI, bukan dua copy yang divergen.

- `export_query.py`: compatibility CLI entrypoint.
- `exporter/connection.py`: create/connect/validate/dispose.
- `exporter/execution.py`: execute + fetch lifecycle.
- `exporter/serialization.py`: value normalization dan data policy.
- `exporter/writers/`: format-specific writing.
- `exporter/progress.py`: typed events / CLI adapter.
- `exporter/validation.py`: query/path/format validation.
- `exporter/service.py`: orchestrasi reusable.
- `workers/sql-worker/`: sidecar entrypoint menggunakan library existing yang sama.

### 8.6 Acceptance criteria SQL

| ID | Acceptance |
|---|---|
| SQ-AC-01 | CLI old workflow dan GUI workflow menghasilkan header/order/row counts/values yang setara pada fixture yang sama. |
| SQ-AC-02 | CSV exact baseline encoding/delimiter, JSON parseable dan XLSX dua sheet; leading zeros, quoted commas, newline, Unicode, NULL, decimals teruji. |
| SQ-AC-03 | SQLite demo berjalan tanpa DB production. Oracle 11.2 diuji pada test instance yang diizinkan, atau tandai status `not verified` beserta blocker. |
| SQ-AC-04 | Export 100k dan 1M synthetic rows tidak mengirim rows ke UI atau menahan seluruh dataset di RAM; catat peak RSS/time. |
| SQ-AC-05 | Cancel/timeout/error injection tidak mempublikasikan file final dan connection/worker ditutup; server-side cancellation diuji terpisah. |
| SQ-AC-06 | Credential tidak ditemukan dalam logs, argv, history, Git fixtures, atau output manifest. |
| SQ-AC-07 | Batas Excel dan duplicate JSON alias menghasilkan pesan yang benar, bukan silent truncation. |
| SQ-AC-08 | Query validation menolak input yang jelas unsupported; read-only privilege diuji pada database test. |

## 9. Task lifecycle dan IPC contract

### 9.1 Tauri command interface (proposed v1)

Gunakan typed request/response Rust (`serde`) dan TypeScript. Validasi input di Rust, bukan hanya UI. Command names boleh disesuaikan selama contract terdokumentasi.

| Command | Tujuan |
|---|---|
| `get_capabilities()` | Version, supported formats, optional engines, Oracle client status |
| `start_conversion(request, channel)` | Validate paths, create job, return task ID, stream progress |
| `start_sql_export(request, channel)` | Validate profile/format/query, create job, return task ID |
| `test_connection(profile_id, ...)` | On-demand worker, no credential returned |
| `cancel_task(task_id)` | Request cooperative cancellation, escalate if necessary |
| `get_task(task_id)` | Query current state / output references |
| `list_profiles`, `save_profile`, `delete_profile` | Nonsecret profile management + OS credential integration |
| `open_output(task_id, artifact_id)` | Open only recorded, revalidated output paths, not arbitrary shell command |
| `get_settings`, `save_settings` | Scoped per-user settings |

### 9.2 Rust ↔ Python protocol

- Subprocess on demand; no HTTP server, no localhost port, no persistent daemon, no shell concatenation.
- Use explicit bundled worker executable path. Spawn with stdin/stdout/stderr pipes; suppress unwanted console windows for release. Ensure binary path and runtime resources are known/trusted.
- Request JSON (UTF-8, newline terminated) via stdin. Secrets obtained from credential store or protected IPC payload, never CLI arguments, logs, JSONL output, or temp request files. Python should consume credentials only in memory; do not echo request wholesale.
- Stdout reserved exclusively for JSON Lines events, flushed per line. Stderr reserved for bounded, redacted diagnostics. Drain both concurrently to avoid pipe deadlock. Enforce maximum line/message sizes and validate protocol version, task ID, event ordering and output paths.
- Pass actual result data to file writer, not IPC. Progress updates throttled/coalesced (e.g. ~5–10/s) so GUI remains responsive. Cancellation must be able to interrupt waiting operations when driver supports it; use dedicated control thread/message handling or supported native cancellation, not a read loop blocked by synchronous query execution.
- Parent owns worker lifecycle; bounded grace timeout then terminate process/tree if required. On Windows consider Job Object with kill-on-close for child tree, verify under installer/process policy. Prevent orphan workers after app close/crash.

Request example (credentials omitted):

```json
{"protocol_version":1,"task_id":"export-001","action":"export_query","payload":{"profile_id":"demo-sqlite","format":"csv","sql":"SELECT 1 AS ID","output_dir":"<approved-dir>","progress_mode":"stream"}}
```

Event example:

```jsonl
{"protocol_version":1,"task_id":"export-001","seq":1,"event":"started","phase":"connect"}
{"protocol_version":1,"task_id":"export-001","seq":2,"event":"progress","phase":"execute","elapsed_ms":100}
{"protocol_version":1,"task_id":"export-001","seq":3,"event":"progress","phase":"fetch_export","rows":1000,"total_rows":null,"elapsed_ms":900}
{"protocol_version":1,"task_id":"export-001","seq":4,"event":"artifact_ready","artifact":{"kind":"csv","relative_path":"result.csv"}}
{"protocol_version":1,"task_id":"export-001","seq":5,"event":"completed","rows":1000,"elapsed_ms":1200}
```

Example numbers are illustrative. Other events: `warning`, `error`, `cancel_requested`, `cancelled`. Error fields: stable `code`, safe `message`, `retryable`, optional redacted diagnostics. Rust only accepts `completed` when expected artifacts exist and pass final validation/publish; malformed protocol, nonzero process exit, missing terminal event, or invalid path => failure. Rust manages final app-visible status; one terminal event per task. Version the contract and test it independently.

Cancellation control example:

```json
{"protocol_version":1,"task_id":"export-001","action":"cancel"}
```

### 9.3 Task states and output publishing

```mermaid
stateDiagram-v2
  [*] --> Queued
  Queued --> Running
  Queued --> Cancelled
  Running --> Publishing
  Running --> Cancelling
  Running --> Failed
  Publishing --> Succeeded
  Publishing --> Partial
  Publishing --> Failed
  Cancelling --> Cancelled
  Cancelling --> Failed
```

Maintain task ID, module, timestamps, current phase, progress, warning count, status, allowed output refs. Define cancellation boundary at publish: commit point must be atomic/no-clobber; once successful commit occurs, report success/partial rather than falsely claiming cancellation. Use staging on same destination volume, safe rename/publish primitive with no overwrite, race handling, cleanup. Rust revalidates staged artifacts before finalizing. Do not use `exists()` check alone as overwrite protection. Crash recovery cleans only app-owned staging directories marked with task IDs, never arbitrary user folders.

Task manager defaults (proposed, tune by test): one concurrent SQL export; 1–2 document jobs initially; configurable bounded batch size and per-format time/size/page/pixel/decompression limits. Avoid running blocking native parser on async runtime thread. Queue additional jobs rather than spawning unbounded threads. Progress indeterminate when total unknown.

## 10. Proposed monorepo layout

Keep both original modules at their existing paths. The layout below is a target, not an instruction to blindly move files. Avoid duplicate business logic and excessive crates before needed.

```text
ai-context/
├── .freebuff/                         # leave untouched unless requested
├── file-conversion-4LLM/              # greenfield Rust library/crate
│   ├── Cargo.toml
│   ├── src/
│   │   ├── lib.rs
│   │   ├── detector.rs
│   │   ├── dispatcher.rs
│   │   ├── manifest.rs
│   │   └── converters/                # pdf, office, excel, html, xml, text
│   └── tests/
├── sql-query-exporter/                # existing Python CLI + reusable library
│   ├── export_query.py
│   ├── run.bat
│   ├── requirements.txt
│   ├── README.md
│   └── exporter/
├── apps/
│   └── desktop/
│       ├── package.json
│       ├── src/                       # Vue UI
│       │   ├── views/                 # conversion, sql exporter, settings/history
│       │   ├── components/
│       │   └── services/              # typed IPC adapter
│       └── src-tauri/
│           ├── Cargo.toml
│           ├── tauri.conf.json
│           ├── capabilities/
│           └── src/                   # Rust commands, state, task integration
├── crates/
│   ├── shared-types/                  # optional, request/event/manifest structs
│   └── task-manager/                  # optional, reusable Rust task library
├── workers/
│   ├── sql-worker/                    # imports exporter library
│   └── document-worker/               # add when fallback justified
├── scripts/
│   ├── package-workers.ps1
│   ├── build.ps1
│   └── smoke-test.ps1
├── tests/
│   ├── fixtures/                      # synthetic/redacted only
│   ├── golden/
│   └── integration/
├── handoff/
│   └── prd.md
├── docs/
│   ├── architecture.md
│   ├── compatibility-matrix.md
│   └── packaging.md
├── Cargo.toml                         # workspace
├── Cargo.lock
├── .gitignore
└── README.md
```

Do not introduce extra crate layers unless justified. Root Cargo workspace includes converter crate and Tauri app plus shared crates where useful. Use one source of truth for app protocol/schema. Set up `.gitignore` for `.env`, `.venv/`, outputs, `target/`, `node_modules/`, packaged binaries/resources, task DB/logs, temporary staging and local toolchain artifacts. Keep lockfiles and reproducible build configs tracked.

## 11. Production build, packaging, dan lifecycle

### 11.1 Requirement utama: no manual startup

Production UI dibangun dengan Vite (`npm run build` atau script yang disepakati) menjadi static assets dan dibundel oleh Tauri. Vite development server hanya digunakan untuk development. Rust menjalankan packaged Python sidecar secara otomatis saat dibutuhkan. `.venv` hanya untuk development/build, tidak perlu dibuat atau diaktifkan pada komputer end user.

| Komponen | Development/build | Production end user |
|---|---|---|
| Rust/Cargo | Required | Tidak perlu install |
| Node/npm/Vite | Required | Tidak perlu install/start |
| Python/.venv | Required untuk worker build | Tidak perlu install/activate jika dibundel |
| `run.bat` | Existing CLI saja | Tidak untuk GUI |
| Tauri app | `tauri dev` | Double click executable |
| Python worker | Dev runtime/packaged test | Spawn on demand, exit setelah task |
| HTTP/Windows service | Tidak | Tidak |
| WebView2 | Diperlukan | Installer detect/provision |
| OCI / Instant Client | Dibutuhkan untuk Oracle test | Dibutuhkan untuk Oracle 11.2 saja |
| Optional Office/OCR | Berdasarkan test | Hanya fitur tertentu, capability checks |

### 11.2 Distribution choice

Default: satu NSIS Windows x64 installer (`AI-Context-Setup.exe` atau nama versi yang dihasilkan Tauri), menginstal satu entry point `AI Context.exe` beserta sidecar dan resources. MSI opsional. Portable ZIP P1. Tidak memaksakan single physical file; user cukup menjalankan satu executable utama. PyInstaller `onedir` dipilih karena menghindari ekstraksi onefile berulang dan memudahkan distribusi native DLL; build/test the actual packaged tree.

```text
Installed AI Context/
├── AI Context.exe
├── workers/
│   ├── sql-worker/
│   │   ├── sql-worker.exe
│   │   └── _internal/                 # PyInstaller dependencies
│   └── document-worker/               # optional, own dependencies
└── resources/                         # approved bundled models/templates/libs
```

Tauri sidecar config (`externalBin`) memiliki platform/target-triple naming requirements dan hanya membundel binary yang dikonfigurasi. Untuk PyInstaller onedir, pastikan DLL dan `_internal` tree ikut dimasukkan via bundle resources dan struktur relatifnya tetap utuh. Bisa menggunakan resource-bundled executable yang dipanggil dari Rust dengan path yang di-resolve dari resource directory; jangan menganggap `externalBin` otomatis membundel dependency folder. Uji release path yang mengandung spasi dan Unicode. Jangan bergantung pada current working directory, developer paths, atau Python global di PATH.

Writable settings/history/logs berada di per-user application data directory; output user-selected. Jangan menulis ke Program Files. Installer perlu least privilege sesuai deployment policy, upgrade tanpa menimpa data pengguna, uninstall tidak menghapus output user. Periksa code signing/SmartScreen, antivirus false positives, dan enterprise restrictions.

### 11.3 Dependency strategy

- WebView2 runtime: pilih offline installer option untuk target kantor; detect existing runtime, provision sesuai kebijakan IT. Online bootstrapper boleh sebagai installer alternatif, bukan syarat converter offline.
- Oracle Instant Client 19: existing user installation atau redistributable bundle jika lisensi/IT mengizinkan. Jangan redistribusikan otomatis sebelum approval. Tanpa OCI, GUI dan converter tetap berjalan; Oracle profile memberi actionable setup message.
- Office/LibreOffice: optional rendering/legacy engine. Jika tidak ada, extract data dengan engine yang tersedia dan status partial bila fitur diminta tidak dapat dilakukan. Disable macros, external links, network fetch dan unsafe automation; isolasi conversion process/profile.
- OCR/layout models: bundle approved local resources, checksum dan license; no silent first-run download. Jika pengguna memasang optional module, tampilkan kebutuhan resource secara jelas.
- Build pipeline boleh mengakses registries yang disetujui untuk mengambil dependency. End-user runtime tidak memerlukan npm, pip, package registry, atau internet untuk konversi lokal. Query remote tetap memerlukan jaringan ke database yang disetujui.

### 11.4 Release acceptance

- Clean Windows x64 VM tanpa Node.js, Rust, Python, `.venv`, atau source repo: install dan buka app, konversi fixture native, SQLite export dari GUI, cancel dan close. Tidak menjalankan command manual.
- Offline VM: core features berjalan dengan prerequisite/resources yang telah dibundel; tidak ada pip/npm/model download, localhost server, atau persistent worker.
- OCI unavailable: app tetap usable; Oracle profile menampilkan diagnosis. OCI 19 tersedia: uji Oracle 11.2 pada lingkungan test yang diizinkan.
- Verify worker child exits setelah task/close, stdout/stderr protocol, paths dengan spasi/Unicode, upgrade/uninstall, output non-overwrite, dan no secret in installer.

## 12. Security, privacy, reliability, licensing

| Risiko | Mitigasi |
|---|---|
| Akses filesystem di luar pilihan user | Pilihan eksplisit user sebagai satu-satunya batas; tanpa allowlist folder sehingga direktori mana pun dapat dipilih; validasi canonical path untuk menolak reparse/junction escape ke luar target pilihan; no broad shell permission |
| ZIP bomb / path traversal | Decompression/file-count limits, safe entry paths, no extraction outside staging, reject unsafe symlinks/absolute paths |
| Malformed documents | Parser limits, optional worker isolation, timeout, resource caps, reject unsupported encrypted inputs atau explicit password flow |
| HTML/XML injection / XXE | Sanitize previews, escape content, disable external entities/resource loads; never execute script/macro |
| WebView privilege escalation | Restrictive Tauri capabilities, CSP, no remote code/CDN, minimal allowlisted commands, no arbitrary shell execution |
| Credential exposure | OS credential store, redacted errors/logs, no argv/manifest secrets, safe imports, no auto-store plaintext |
| Database side effects | Dedicated read-only privileges, dialect-aware validation, transaction safeguards where available, test only authorized DB |
| Spreadsheet formula injection | Explicit string writes in XLSX; warn or optional safe CSV mode for spreadsheet use |
| Large job exhaustion | Bounded queue/threads/memory/disk, preview caps, streaming, timeouts, user cancellation |
| Partial/overwritten file | Same-volume staging, atomic no-clobber publish, cleanup/recovery scoped to app-owned directories |
| Sensitive exports | Local only, no telemetry, logs metadata-only, history opt-out, user-managed output access |
| Supply chain / redistribution | Lockfiles, dependency audit, SBOM/license inventory, release signing as appropriate, approved native DLLs |

License gates: verify exact dependency version and transitive licenses, including model/data assets. PyMuPDF AGPL/commercial terms must be reviewed before using in a proprietary distribution; do not assume process isolation resolves license obligations. Oracle Instant Client redistribution must be approved per applicable terms. Review Kreuzberg, PDFium, Docling, Pandoc, LibreOffice and other engines with their transitive components. Produce `THIRD_PARTY_NOTICES` as required. License incompatibility is a legitimate reason to select a different engine.

## 13. Testing and performance plan

Use deterministic synthetic/redacted fixtures and golden outputs. Compare semantic content, source references, not only output size. Automated unit and integration tests should run without Oracle credentials or optional licensed software; optional integration tests explicitly skip with reason. Never substitute passing mocks for verified Oracle compatibility.

| Test group | Cases / metrics |
|---|---|
| Document fidelity | Multi-column PDF, table spanning pages, scanned PDF, DOCX with merged table and image, PPTX notes/chart, HTML Oracle-style report, XML attributes/namespaces/order, RTF, ODT, legacy DOC |
| Excel fidelity | Multiple sheets, 100k rows, leading-zero ID, numeric/date formatting, hidden content, formula with/without cache, error cells, image anchors, chart series, merged cells, large workbook, XLS legacy |
| Export parity | SQLite fixture and golden CSV/XLSX/JSON, Decimal, NULL, ISO dates, Unicode, newline/quotes, duplicate aliases, CLOB/BLOB on approved Oracle test |
| Database performance | 100k/1M rows, stream vs spool, rows/sec, elapsed, peak RSS, temp disk, driver errors, timeout/cancel |
| Conversion performance | PDF 100 pages, batch 1k small fixtures, peak RSS, CPU, throughput, failure rate, output completeness and reading order |
| Security | Path mana pun yang dipilih user diterima (uji folder sementara di tiap volume yang tersedia), penolakan hanya untuk path yang tidak dipilih dan traversal di dalam arsip, ZIP bomb bounded fixture, malicious HTML, XXE, unsafe SQL, credential redaction |
| IPC/task | Protocol schema validation, malformed event, crash, no terminal event, broken pipe, cancel race, app shutdown, task ID isolation |
| Packaging | Clean Windows VM, offline, no manual services, paths with spaces, missing optional components, update/uninstall |

Benchmark methodology: record OS/CPU/RAM/disk, library versions, input fixture hash, warm/cold mode, run repetitions, wall time, peak working set and output parity. Use same data and settings across engines. Do not set arbitrary promises about Rust speedup or RAM limits without baseline; establish measurable targets from phase 0. MVP gate: no known correctness regression, no unbounded full-result buffering, UI responsive, failures visible, no silent data loss. Performance improvements are secondary to correctness.

## 14. Implementation roadmap and agent checkpoints

| Phase | Scope | Exit criteria |
|---|---|---|
| 0 — Discovery / PoC | Inspect allowed repo, current requirements and tooling; baseline CLI fixtures; test Tauri release + minimal Python sidecar; PoC Kreuzberg/Calamine on Windows; license/dependency matrix | Document verified capabilities and blockers; choose pinned stack; show release app launching worker offline; no repo changes outside authorized scope |
| 1 — Desktop foundation | Vue/Tauri shell, two menus, typed IPC, path validation tanpa batas direktori, settings, task lifecycle, basic logs | `tauri dev` and release shell open; both routes work; task start/cancel mock tested |
| 2 — SQL integration | Extract reusable service, preserve CLI, SQLite GUI export, Oracle profile/test diagnostics, CSV/XLSX/JSON, progress/cancel | SQL-AC baseline and parity tests pass; Oracle compatibility verified or explicitly blocked; no plaintext credentials |
| 3 — Converter core | Rust dispatcher, format adapters, manifest, Markdown/CSV/JSON/image extraction, batch processing | Core formats tested individually; valid manifests, no overwrite, warnings on unsupported features |
| 4 — Advanced capabilities | XLSX chart/formula/media mapping, optional OCR, PDF layout fallback, legacy Office, optional render worker | Capability matrix updated; fixture accuracy validated; partial status honest; no unwanted downloads |
| 5 — Hardening / performance | Security tests, resource limits, crash recovery, cancellation, benchmark Rust vs Python, docs | Regression and failure tests pass; benchmark report records evidence; no unnecessary rewrite |
| 6 — Distribution | PyInstaller onedir + Tauri NSIS, offline dependencies, clean VM, build scripts/CI | Installer works from clean supported Windows; release acceptance passes; notices and known limitations documented |

Agent should begin with phase 0 and implement in small commits/branches following repository rules. Do not implement every optional feature at once. Suggested first vertical slice: open Tauri release app -> click SQL menu -> SQLite synthetic SELECT -> worker -> CSV -> show success and output path. Then implement a minimal XLSX/PDF conversion path in Rust with manifest to validate end-to-end architecture.

## 15. Definition of done (MVP)

- [ ] One Windows desktop entry point, two primary menus, no manual Vite/venv/backend startup.
- [ ] Rust core genuinely owns tasks, config, security and conversion routing; Python is a reusable on-demand worker, not an always-running server.
- [ ] Original SQL CLI is still usable and regression tests demonstrate equivalent output on fixtures.
- [ ] CSV, XLSX and JSON export meet baseline and correctness requirements; Oracle 11.2 actual test status documented honestly.
- [ ] File Conversion 4LLM supports the validated core formats with content-aware artifacts and manifest; any missing visual, legacy or OCR features explicitly reported.
- [ ] All input/output paths validated; user can pick any folder on any drive and the app accepts it; no broad scanning or arbitrary shell execution.
- [ ] Progress honest, cancel tested, UI responsive, no orphan worker on close, no overwrite or misleading partial result.
- [ ] No data/credentials sent to cloud; no secret material in logs or Git; read-only account guidance and limits documented.
- [ ] Installer and offline runtime tested on a clean Windows x64 environment with necessary bundled prerequisites.
- [ ] README/build instructions, compatibility matrix, tests, known limitations, and third-party license notices available.

## 16. Decisions, assumptions, and unresolved items

### Confirmed by user / conversation

- One desktop EXE application with two project menus: file conversion for LLM and SQL query exporter.
- Rust-based application is desired; hybrid design has been discussed as preferred, not a requirement to rewrite everything to Rust.
- `file-conversion-4LLM` is currently empty; implement from scratch.
- SQL exporter already exists in Python, with the behavior summarized in section 2.
- Production user should not need to start Vite or activate `.venv` manually.
- Never access drive E (aturan untuk coding agent, bukan untuk aplikasi).
- User bebas mengunggah dan mengunduh file dari/di direktori mana pun. Tidak ada pembatasan folder atau drive di aplikasi (APP-11).

### Proposed design defaults (not individually approved by user)

- Product name AI Context, Windows x64-first, Tauri 2 + Vue 3 + TypeScript, Rust-first hybrid with Python sidecar, NSIS single installer, on-demand processes.
- Smart conversion default, local-only processing, CSV default, optional visual/OCR fallbacks, history/settings, SQLite storage, credential manager, streaming default for GUI.
- Suggested crate list, IPC schema, folder layout, phase priorities and test matrix are proposals. Agent may simplify after documenting trade-offs and preserving product requirements.

### Open validation items

1. Exact repository contents, dependency files, existing conventions, and toolchain versions — inspect authorized working tree only.
2. Kreuzberg/Calamine actual Windows support for extraction, chart/image anchors, legacy DOC/RTF/ODT, OCR and packaging; choose fallback from evidence, not feature marketing.
3. Exact supported Windows versions, enterprise WebView2/VC runtime policy, x64 architecture and installer admin permissions.
4. Oracle server release/patch, approved Instant Client, OCI runtime setup, precision, LOB and cancellation behavior on permitted test DB; production credentials are not provided.
5. Whether Microsoft Office or LibreOffice is available and allowed; no assumptions for chart rendering.
6. Licensing/redistribution approvals (especially Oracle client, PyMuPDF and models), acceptable installer size and code-signing policy.
7. Performance baselines, user-selected output defaults and history retention policy; tune after tests.

### Handoff limitations

This PRD uses the supplied exporter script, BAT launcher, README, screenshot, and conversation design. The full repository has not been inspected; no application build, dependency PoC, benchmark, Oracle connection, or code change has been performed. Library names are candidates unless otherwise designated. The coding agent is expected to validate the chosen implementation and report actual blockers instead of inventing support claims.

**End of PRD.**
