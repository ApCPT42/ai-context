# Batas konversi File Conversion 4LLM

Hasil uji nyata pada 14-15 Desember 2026 di Windows x64. File uji dibuat dengan
python-docx, XlsxWriter, python-pptx, dan ekspor PDF LibreOffice. File uji objek tertanam juga dibuat dengan Word, PowerPoint 2007, dan LibreOffice. File
uji header/footer dibuat dengan Word lalu dikonversi ke ODT dengan LibreOffice. File
uji objek tertanam RTF dibuat dengan Word 2007 berisi objek Excel. File uji
SmartArt memakai contoh dari Apache POI dan python-docx. File uji sel gabungan
ODT dibuat dengan LibreOffice. File uji daftar lama RTF memakai format `\pn`
sesuai spesifikasi RTF 1.5. File uji gambar dan chart XLS dibuat dengan Excel 2007.
Semua file memakai isi yang umum dipakai orang: heading, teks tebal/miring,
daftar, tabel, gambar, angka, tanggal, formula, chart, dan catatan pembicara.

## Hasil uji

| Format | Isi uji | Status | Peringatan |
| --- | --- | --- | --- |
| DOCX | Heading, teks tebal/miring, 2 butir daftar, tabel dengan sel gabungan, gambar | Partial | `MERGED_CELLS_FLATTENED` |
| PDF | 1 halaman dari DOCX, teks, tabel, gambar | Partial | `LAYOUT_NOT_RECONSTRUCTED` |
| XLSX | 2 sheet terlihat, 1 sheet tersembunyi, angka, tanggal, 4 formula, gambar, chart | Partial | `CHART_RENDER_UNAVAILABLE` |
| PPTX | 3 slide, bullet, tabel, gambar, catatan pembicara, chart | Partial | `CHART_RENDER_UNAVAILABLE` |

Status `Partial` berarti teks dan data utama sudah ada, tetapi sebagian isi
tidak diekstrak. Peringatan ditulis di `manifest.json` dan `README.md` di dalam
setiap paket.

## Batas DOCX

- Daftar berurutan mempertahankan format desimal, huruf kecil, huruf besar,
  Romawi kecil, dan Romawi besar, termasuk nilai mulai dari `w:start` dan
  `w:startOverride`, serta prefix dan suffix dari `w:lvlText` (contoh
  `Bab %1)` dan multilevel `%1.%2.`). Format nomor lain ditulis dengan angka
  desimal dan diberi peringatan `LIST_FORMAT_SIMPLIFIED`.
- Sel tabel gabungan ditulis sebagai sel terpisah. Kolom berikutnya tetap pada
  posisinya, dan sel gabungan menjadi sel kosong. Peringatan:
  `MERGED_CELLS_FLATTENED`.
- Catatan kaki dan catatan akhir diekstrak ke bagian `## Footnotes` dan
  `## Endnotes`. Setiap catatan memakai penanda `[^n]` pada teks dan baris
  `[^n]: isi` di bagian akhir. Catatan tanpa rujukan di teks tidak diekstrak
  dan diberi peringatan `NOTES_NOT_EXTRACTED`.
- Komentar diekstrak ke bagian `## Comments`. Setiap komentar memakai penanda
  `[^c1]`, `[^c2]`, dan seterusnya pada teks, dengan baris
  `[^c1]: Nama: isi` di bagian akhir. Tanggal dari atribut `w:date` ditulis
  `[^c1]: Nama (tanggal): isi`. Status selesai dari `word/commentsExtended.xml`
  ditulis `[resolved]` setelah nama, contoh `[^c1]: Nama [resolved] (tanggal): isi`.
  Instruksi field di dalam komentar tidak ikut ditulis. Komentar tanpa rujukan di
  teks tidak diekstrak dan diberi peringatan `COMMENTS_NOT_EXTRACTED`.
- Tabel bersarang ditulis sebagai teks di dalam sel induk. Baris dipisah
  `<br>` dan sel dipisah `\|` (pipe yang di-escape). Struktur tabel bersarang
  tidak dipertahankan. Peringatan: `NESTED_TABLE_FLATTENED`.
- Data chart disimpan di `charts/*.json`: tipe, judul, seri, kategori cached,
  dan nilai cached. Chart modern Office 2016+ (`cx:chartSpace`: waterfall,
  treemap, sunburst, funnel, box and whisker, histogram, Pareto) juga diekstrak.
  Gambar chart tidak dirender. Peringatan: `CHART_RENDER_UNAVAILABLE`. Chart
  yang tidak dapat dibaca ditandai `CHARTS_NOT_EXTRACTED`.
- Teks SmartArt diekstrak dari data diagram (`dgm:dataModel`) dalam urutan
  node, dipisah `; `. Titik tata letak (`parTrans`, `sibTrans`, `pres`, `doc`)
  dilewati. Diagram yang part datanya hilang atau rusak memberi peringatan
  `SMARTART_NOT_EXTRACTED`.
- Objek tertanam (OLE) disalin ke `embeddings/` dan dicatat di
  `metadata/embeddings.json`. File yang didukung (DOCX, PPTX, XLSX, XLS, PDF,
  ODT, RTF, teks, CSV, JSON, XML, HTML) dikonversi ke `embedded/<n>/` dan
  ditautkan di Markdown. Konversi bersarang dibatasi satu tingkat. File yang
  tidak bisa dikonversi tetap disalin dan memberi peringatan
  `EMBEDDED_OBJECTS_NOT_CONVERTED`; objek yang hilang, rusak, atau melewati
  batas 16 MiB per objek dan 50 objek per dokumen memberi peringatan
  `EMBEDDED_OBJECTS_SKIPPED`. Macro tidak diekstrak. Peringatan:
  `MACROS_IGNORED`. Format objek dideteksi dari isi file, jadi `.bin` berisi
  PDF atau XLSX dan OLE gabungan dengan stream `CONTENTS`/`Package`/`Workbook`
  tetap dikonversi.
- Header dan footer dari part yang dirujuk `w:headerReference` dan
  `w:footerReference` diekstrak ke bagian `## Header` dan `## Footer`. Tabel,
  gambar, dan tautan ikut diekstrak. Instruksi field kompleks (misalnya `PAGE`)
  tidak ditulis; hanya hasil tampilannya. Part header/footer yang hilang atau
  rusak memberi peringatan `HEADERS_FOOTERS_NOT_EXTRACTED`.
- Gambar disalin ke `images/`. Teks alternatif dipakai bila ada.
- Hyperlink dari `w:hyperlink` dan field `HYPERLINK` (`w:fldSimple` maupun field
  kompleks) ditulis `[teks](url)` untuk URL `http`, `https`, dan `mailto`, serta
  `[teks](#bookmark)` untuk tautan internal ke bookmark yang ada di dokumen.
  Label berformat tebal/miring ikut dipertahankan. Field lain (misalnya `PAGE`)
  hanya menulis hasil teksnya. Tautan ke tujuan yang tidak didukung atau
  bookmark yang tidak ditemukan tetap menulis teksnya tanpa tautan dan memberi
  peringatan `LINKS_NOT_EXTRACTED`. Jumlah hyperlink ditulis di ringkasan.

## Batas PDF

- Teks diambil per halaman (`## Page 1`, `## Page 2`, dan seterusnya).
- Gambar diekstrak ke `images/`. Gambar JPEG disalin apa adanya; gambar lain
  dirender menjadi PNG. Daftar gambar ada di `metadata/images.json` dan bagian
  `## Images` di Markdown. Gambar yang gagal atau melewati batas ukuran diberi
  peringatan `IMAGES_NOT_EXTRACTED`.
- Ukuran gambar dicek dari metadata sebelum bitmap dibuat: maksimal 25 juta
  piksel dan 10.000 piksel per sisi. Bitmap halaman untuk OCR maksimal 6 juta
  piksel.
- Tabel sederhana ditulis sebagai tabel Markdown. Tabel dikenali bila ada
  minimal tiga baris berurutan dengan jumlah sel sama, tepi kolom sejajar, dan
  setiap sel maksimal 40 karakter serta 6 kata. Blok ditolak bila ada sel yang
  berakhir dengan koma, titik koma, atau tanda hubung, bila seperempat sel atau
  lebih dimulai dengan huruf kecil, atau bila seperempat sel atau lebih berakhir
  dengan titik, tanda tanya, atau tanda seru. Aturan ini mencegah teks dua atau
  tiga kolom berubah menjadi tabel. Sel yang terbungkus ke beberapa baris, sel
  gabungan, dan tata letak kolom bertingkat tidak dipertahankan. Teks halaman
  lain tetap ditulis. Peringatan: `LAYOUT_NOT_RECONSTRUCTED`.
- Halaman tanpa lapisan teks (scan) butuh paket OCR Windows yang terpasang.
- Tautan dari anotasi link diekstrak ke bagian `## Links` di akhir Markdown.
  Tautan URL ditulis `- Page N: [teks](url)`; URL tanpa teks menjadi
  `- Page N: <url>`. Tautan ke halaman lain dalam dokumen yang sama ditulis
  `- Page N: [teks](#page-M)`. Teks tautan diambil dari teks di dalam kotak
  link. Tautan tidak ditandai langsung di dalam teks halaman. Tautan yang
  memakai aksi lain atau tidak dapat dibaca memberi peringatan
  `LINKS_NOT_EXTRACTED`.
- Outline/bookmark PDF diekstrak ke bagian `## Outline` di awal Markdown dalam
  urutan bertingkat. Setiap entri ditulis `- [judul](#page-N)` untuk tujuan
  halaman dan `- [judul](url)` untuk tujuan URL. Entri bertingkat diindentasi
  dua spasi per tingkat. Entri tanpa tujuan ditulis sebagai judul biasa tanpa
  tautan dan memberi peringatan `OUTLINE_NOT_EXTRACTED`. Batas entri adalah
  2000 entri dan kedalaman 32 tingkat.

## Batas HTML

- Gambar lokal dengan path relatif disalin ke `images/` dan tautan Markdown-nya
  diganti. Path dengan `%20` dan query string didukung. Format yang disalin:
  PNG, JPEG, GIF, WebP, BMP, dan SVG. Ukuran maksimal 16 MiB per gambar.
- Gambar remote (`http`, `https`, `//`), path absolut, path dengan `..`, file
  yang hilang, atau isi yang bukan gambar yang dikenali tetap ditulis sebagai
  tautan dan memberi peringatan `IMAGES_NOT_EXTRACTED`. Tautan remote memberi
  peringatan `REMOTE_URLS_NOT_FETCHED`.
- Script dan style dilewati dengan peringatan `SCRIPTS_SKIPPED`.

## Batas XLSX

- Data chart disimpan di `charts/*.json`, termasuk kategori dan nilai cached.
  Chart modern (`cx:chartSpace`) juga diekstrak. Gambar chart tidak dirender.
  Peringatan: `CHART_RENDER_UNAVAILABLE`.
- Formula memakai nilai cached di file. File yang tidak menyimpan nilai cached
  (misalnya hasil library) menampilkan `0`. Shared formula diisi dari sel
  induknya dengan referensi relatif yang digeser. Jika sel induk tidak ada,
  peringatan `SHARED_FORMULA_NOT_EXPANDED` muncul.
- Komentar sel legacy dan threaded diekstrak ke `metadata/comments.json` dan
  `metadata/workbook.json` per sheet. Entri legacy memakai `kind: "legacy"`
  dengan `sheet`, `cell`, `author`, `text`. Entri threaded memakai
  `kind: "threaded"`, `id`, `thread_id`, `parent_id`, `created_at`, `resolved`,
  dan `mentions` (`person_id`, `person`, `start_index`, `length`). Balasan
  mewarisi sel dari komentar induknya. Nama penulis diambil dari part persons
  workbook; nama yang tidak diketahui ditulis kosong. Fallback komentar legacy
  yang ditulis Excel untuk thread modern dilewati bila thread-nya berhasil
  diekstrak. Part threaded yang hilang atau tidak terhubung ke sheet tetap
  memberi peringatan `COMMENTS_NOT_EXTRACTED`.
- Hyperlink sel dari elemen `hyperlinks` diekstrak ke `metadata/hyperlinks.json`
  dan daftar `hyperlinks` per sheet di `metadata/workbook.json` dengan
  `cell` dan `target`. Jumlah hyperlink ditulis di `hyperlink_count`. Hyperlink
  juga ditulis ke `content.md` di bagian `## Hyperlinks` sebagai
  `- Sheet!Cell: [teks sel](url)`; teks kosong atau sama dengan target ditulis
  `- Sheet!Cell: <url>`. Hyperlink internal dari atribut `location` ditulis
  `[teks](#Sheet!Cell)`. Rentang sel hyperlink diekspansi per sel, maksimal
  5000 entri per workbook. URL `http`, `https`, dan `mailto` didukung. Record
  yang rusak, relationship yang hilang, atau jenis tautan lain memberi
  peringatan `HYPERLINKS_NOT_EXTRACTED`.
- Conditional formatting diekstrak ke `metadata/conditional_formatting.json` dan
  `metadata/workbook.json` per sheet. Isinya jenis aturan, rentang, operator,
  formula, `cfvo`, warna, prioritas, dan gaya `dxfs` (huruf, isi sel, format
  angka). Aturan di dalam `extLst` (format x14) juga diekstrak: tipe, formula
  `xm:f`, `cfvo`, warna data bar, dan `sqref` dari `xm:sqref`.
- Data validation diekstrak ke `metadata/data_validations.json` dan
  `metadata/workbook.json` per sheet. Isinya jenis, rentang, formula, pesan,
  dan opsi. Nilai `hide_drop_down` berasal dari `showDropDown="1"` (Excel
  memakai arti terbalik: 1 berarti dropdown disembunyikan). Data validation di
  dalam `extLst` (format x14) juga diekstrak.
- Pivot table diekstrak ke `metadata/pivot_tables.json` dan
  `metadata/workbook.json` per sheet. Isinya nama, `cache_id`, lokasi, field
  baris/kolom/filter/nilai, pivot field beserta item, gaya, dan metadata cache
  (tipe sumber, sheet/rentang sumber, jumlah record, nama field, dan shared
  item). Cache record mentah tidak disalin.
- Pivot table yang tidak terhubung ke sheet atau part-nya hilang tetap memberi
  peringatan `PIVOT_NOT_EXTRACTED`. Shared item cache di atas 1000 per field
  dipotong dan memberi peringatan `PIVOT_CACHE_TRUNCATED`.
- Sheet tersembunyi tetap diekstrak. Statusnya ditulis sebagai
  `"state": "hidden"` di `metadata/workbook.json`.
- Angka mengikuti format tampilan Excel, misalnya `"1,200.50"`. Tanggal memakai
  ISO 8601, misalnya `2027-01-15`.
- ID dengan nol di depan tetap teks, misalnya `00001`.

## Batas XLS

- Sel gabungan diekstrak ke `metadata/workbook.json` per sheet pada daftar
  `merged`, misalnya `A1:B1`. Nilai sel tetap ditulis di tabel CSV seperti
  hasil baca sel biasa.
- Komentar sel diekstrak ke `metadata/comments.json` dan
  `metadata/workbook.json` per sheet. Entri memakai `kind: "legacy"` dengan
  `sheet`, `cell`, `author`, dan `text`. Nama penulis diambil dari data
  komentar; tanpa nama, `author` berisi string kosong. Jumlah komentar ditulis
  di `comment_count`.
- Hyperlink sel dari record `HLINK` diekstrak ke `metadata/hyperlinks.json`
  dan daftar `hyperlinks` per sheet di `metadata/workbook.json` dengan
  `cell` dan `target`. Jumlah hyperlink ditulis di `hyperlink_count`. Hyperlink
  juga ditulis ke `content.md` di bagian `## Hyperlinks` sebagai
  `- Sheet!Cell: [teks sel](url)`; teks kosong atau sama dengan target ditulis
  `- Sheet!Cell: <url>`. Hyperlink internal ditulis `[teks](#Sheet!Cell)`.
  Rentang sel hyperlink diekspansi per sel, maksimal 5000 entri per workbook.
  URL, `mailto`, path UNC, dan tautan internal didukung. Moniker lain (misalnya
  tautan file lokal) atau record yang rusak memberi peringatan
  `HYPERLINKS_NOT_EXTRACTED`.
- Format tampilan sel angka mengikuti format tampilan Excel, misalnya
  `00001`, `1,200.50`, `12.5%`, dan `$1,234.50`, termasuk sel formula. Tanggal
  memakai ISO 8601. Format yang belum didukung tetap memakai nilai mentah dan
  memberi peringatan `NUMBER_FORMAT_NOT_APPLIED`.
- Gambar PNG dan JPEG diekstrak dari data gambar BIFF (`MSODRAWINGGROUP`
  dan `MSODRAWING`) ke `images/` dan dicatat di `metadata/workbook.json` pada
  daftar `images`. Format lain, data rusak, atau gambar di atas 16 MiB memberi
  peringatan `IMAGES_NOT_EXTRACTED`.
- Data chart diekstrak ke `charts/*.json`: tipe, judul, seri (referensi nama,
  kategori, nilai), kategori cached, dan nilai cached. Nilai cached diambil
  dari sel sheet yang dirujuk. Posisi anchor chart tidak diisi (`null`) dan
  gambar chart tidak dirender. Peringatan: `CHART_RENDER_UNAVAILABLE` dan
  `LEGACY_XLS_LIMITS`. Chart yang tidak dapat dibaca ditandai
  `CHARTS_NOT_EXTRACTED`. Titik cached di atas batas ditandai
  `CHART_CACHE_TRUNCATED`.

## Batas PPTX

- Data chart disimpan di `charts/*.json`: tipe, judul, seri, kategori cached,
  dan nilai cached. Chart modern Office 2016+ (`cx:chartSpace`) juga diekstrak.
  Gambar chart tidak dirender. Peringatan: `CHART_RENDER_UNAVAILABLE`.
- Chart yang tidak dapat dibaca ditandai `CHARTS_NOT_EXTRACTED`. Teks di slide
  tetap ada.
- Teks SmartArt diekstrak dari data diagram (`dgm:dataModel`) dalam urutan
  node, dipisah `; `. Titik tata letak (`parTrans`, `sibTrans`, `pres`, `doc`)
  dilewati. Diagram yang part datanya hilang atau rusak memberi peringatan
  `SMARTART_NOT_EXTRACTED`.
- Komentar slide legacy dan modern diekstrak ke bagian `### Comments`.
  Komentar legacy ditulis `- Nama: isi`. Thread modern ditulis sebagai bullet
  utama dengan balasan menjorok `  - Nama: balasan`; status selesai ditandai
  `[resolved]` setelah nama penulis. Nama penulis diambil dari
  `ppt/commentAuthors.xml` atau `ppt/authors.xml`; baris tanpa nama penulis
  tetap ditulis tanpa awalan nama. Komentar legacy yang sama dengan komentar
  modern pada slide yang sama dilewati agar tidak dobel. Part komentar yang
  tidak terhubung atau tidak dikenali tetap memberi peringatan
  `COMMENTS_NOT_EXTRACTED`.
- Objek tertanam (OLE) disalin ke `embeddings/` dan dicatat di
  `metadata/embeddings.json`. File yang didukung dikonversi ke `embedded/<n>/`
  dan ditautkan di Markdown; gambar pratinjau di dalam objek ikut diekstrak.
  File yang tidak bisa dikonversi tetap disalin dan memberi peringatan
  `EMBEDDED_OBJECTS_NOT_CONVERTED`; objek yang hilang, rusak, atau melewati
  batas memberi peringatan `EMBEDDED_OBJECTS_SKIPPED`. Format objek dideteksi
  dari isi file, termasuk `.bin` dan OLE gabungan. Pratinjau objek di
  `mc:Fallback` atau `vmlDrawing` ikut diekstrak.
- Teks, bullet, tabel, gambar, dan catatan pembicara diekstrak. Teks tebal,
  miring, dan coret ditulis dengan penanda Markdown `**tebal**`, `*miring*`,
  dan `~~coret~~`, termasuk di catatan pembicara.
- Hyperlink di catatan pembicara ditulis `[teks](url)` untuk URL `http`,
  `https`, dan `mailto`, serta `[teks](#slide-N)` untuk slide lain. Teks
  hyperlink yang tujuannya tidak dapat dibaca tetap ditulis tanpa tautan dan
  memberi peringatan `LINKS_NOT_EXTRACTED`. Jumlah hyperlink di catatan ikut
  dihitung di ringkasan.
- Hyperlink pada teks slide dan sel tabel ditulis `[teks](url)` untuk URL
  `http`, `https`, dan `mailto`. Hyperlink ke slide lain dalam presentasi yang
  sama ditulis `[teks](#slide-N)`. Teks hyperlink yang tujuannya tidak dapat
  dibaca tetap ditulis tanpa tautan dan memberi peringatan
  `LINKS_NOT_EXTRACTED`. Tombol aksi tanpa tujuan hyperlink tidak dihitung.
- Satu file Markdown ditulis per slide di `slides/`.

## Batas RTF

- Teks, paragraf, heading, dan Unicode diekstrak.
- Teks tebal, miring, dan coret ditulis dengan penanda Markdown `**tebal**`,
  `*miring*`, dan `~~coret~~`. Spasi di sekitar teks berpenanda tetap di luar
  penanda. Perintah `\plain` menghapus format teks sesudahnya.
- Hyperlink dari field `HYPERLINK` ditulis `[teks](url)` untuk URL `http`,
  `https`, dan `mailto`, termasuk label berformat tebal/miring. Spasi di luar
  tautan tetap di luar label. Field lain (misalnya `PAGE`) hanya menulis hasil
  teksnya. Tautan ke tujuan yang tidak didukung atau tidak dapat dibaca
  (misalnya tautan ke bookmark dalam dokumen) tetap menulis teksnya tanpa
  tautan dan memberi peringatan `LINKS_NOT_EXTRACTED`. Jumlah hyperlink ditulis
  di ringkasan.
- Gambar PNG dan JPEG diekstrak ke `images/` dan diberi tautan Markdown.
  Gambar ganda yang identik hanya disimpan sekali. Format gambar lain, data
  rusak, atau gambar di atas 16 MiB diberi peringatan `IMAGES_NOT_EXTRACTED`.
- Catatan kaki dan catatan akhir diekstrak ke bagian `## Footnotes` dan
  `## Endnotes`. Setiap catatan memakai penanda `[^n]` atau `[^e1]` pada teks
  dan baris `[^n]: isi` di bagian akhir.
- Daftar memakai label dari `listtext`/`pntext`, atau tabel daftar RTF
  (`listtable`/`listoverridetable`) dengan format desimal, Romawi, huruf, dan
  bullet. Daftar format lama `\pn` juga diekstrak: label diambil dari `pntext`
  bila ada, atau dibuat dari `\pnlvlblt`/`\pnlvlbody`, `\pnstart`, dan format
  angka (`\pndec`, `\pnucrm`, `\pnlcrm`, `\pnucltr`, `\pnlcltr`). Grup `\pn`
  yang tidak dikenali tetap memberi peringatan `LIST_NUMBERING_NOT_EXTRACTED`.
-   Komentar/annotasi diekstrak ke bagian `## Comments` dengan penanda `[^c1]`,
  `[^c2]`, dan seterusnya pada teks, serta baris `[^c1]: Nama: isi` di bagian
  akhir. Isi beberapa paragraf digabung menjadi satu baris. Nama penulis
  diambil dari `atnauthor`; tanpa nama, baris hanya berisi isi komentar.
  Tanggal dari `\atndate` (format DTTM) ditulis `[^c1]: Nama (tanggal): isi`.
  Referensi komentar (`atnref`) belum ditulis. Anotasi kosong atau rusak tetap
  memberi peringatan `NOTES_NOT_EXTRACTED`.
- Tabel diekstrak sebagai tabel Markdown. Sel gabungan ditulis sebagai sel
  terpisah dan diberi peringatan `MERGED_CELLS_FLATTENED`.
- Header dan footer dari `header*`/`footer*` diekstrak ke bagian `## Header`
  dan `## Footer`. Header/footer yang identik hanya ditulis sekali.
- Teks kotak teks (`shptxt`) diekstrak sebagai paragraf di posisi anchor-nya.
  Properti bentuk (`sp`/`sn`/`sv`) dan fallback `shprslt` dilewati agar teks
  tidak dobel. Jumlah kotak teks ditulis di ringkasan.
- Objek tertanam OLE dibaca dari `objdata`, disimpan ke `embeddings/`,
  dicatat di `metadata/embeddings.json`, dan dikonversi ke `embedded/<n>/`
  bila formatnya didukung. Objek yang datanya hilang atau rusak memberi
  peringatan `OBJECTS_NOT_EXTRACTED`.

## Batas ODT

- Catatan kaki dan catatan akhir diekstrak ke bagian `## Footnotes` dan
  `## Endnotes` dengan penanda `[^n]` dan `[^en]`.
- Daftar berurutan memakai format desimal (`1`), huruf kecil (`a`), huruf besar
  (`A`), Romawi kecil (`i`), dan Romawi besar (`I`), termasuk nilai mulai dari
  `text:start-value` serta prefix dan suffix dari `style:num-prefix` dan
  `style:num-suffix` (contoh `Bab 1)`). Tanpa `style:num-suffix`, suffix bawaan
  adalah titik. `loext:num-list-format` dari LibreOffice juga dibaca untuk
  prefix/suffix yang tidak ditulis sebagai atribut. Format nomor lain ditulis
  dengan angka desimal dan diberi peringatan `LIST_FORMAT_SIMPLIFIED`.
- Komentar/annotasi ODT diekstrak ke bagian `## Comments` dengan penanda
  `[^c1]`, `[^c2]`, dan seterusnya pada teks, serta baris `[^c1]: Nama: isi`
  di bagian akhir. Isi beberapa paragraf dan daftar dalam anotasi digabung
  menjadi satu baris. Nama penulis diambil dari `dc:creator`; tanpa nama, baris
  hanya berisi isi komentar. Balasan thread ditulis sebagai komentar terpisah.
  Tanggal dari `dc:date` ditulis `[^c1]: Nama (tanggal): isi`. Status selesai
  dari `loext:resolved="true"` ditulis `[resolved]` setelah nama, contoh
  `[^c1]: Nama [resolved] (tanggal): isi`.
- Gambar diekstrak ke `images/`; tabel menjadi tabel Markdown. Baris di dalam
  `table:table-header-rows`, `table:table-rows`, dan `table:table-footer-rows`
  ikut diekstrak sesuai urutannya, termasuk baris judul berulang dari
  LibreOffice.
- Sel tabel gabungan ditulis sebagai sel terpisah. Kolom berikutnya tetap pada
  posisinya, dan sel gabungan menjadi sel kosong. Peringatan:
  `MERGED_CELLS_FLATTENED`.
- Tabel bersarang ditulis sebagai teks di dalam sel induk. Baris dipisah
  `<br>` dan sel dipisah `\|` (pipe yang di-escape). Struktur tabel bersarang
  tidak dipertahankan. Peringatan: `NESTED_TABLE_FLATTENED`.
- Teks tebal, miring, dan coret dari `text:span` dan style karakter ditulis
  dengan penanda Markdown `**tebal**`, `*miring*`, dan `~~coret~~`. Style
  induk (`style:parent-style-name`) ikut dibaca.
- Header dan footer dari `style:master-page` di `styles.xml` diekstrak ke
  bagian `## Header` dan `## Footer`. Tabel dan gambar ikut diekstrak.
- Objek tertanam OLE (`draw:object-ole`) dan spreadsheet ODF tertanam
  (`draw:object`) diekstrak ke `embeddings/`, dicatat di
  `metadata/embeddings.json`, dan dikonversi ke `embedded/<n>/`. Spreadsheet
  ODF menjadi `tables/*.csv` dan `metadata/workbook.json`. Objek yang datanya
  hilang atau melebihi batas memberi peringatan `EMBEDDED_OBJECTS_SKIPPED`.

## Batas gambar

- Format gambar yang didukung: PNG, JPEG, GIF, BMP, TIFF, dan WebP.
- Hanya teks hasil OCR Windows yang diambil, ke `content.md` dengan bagian
  `## OCR Result`. GIF dan TIFF multi-halaman hanya memakai frame pertama.
- Ukuran gambar dicek dari header sebelum decode: maksimal 25 juta piksel dan
  10.000 piksel per sisi. Gambar yang lebih besar ditolak dengan kode
  `image_too_large`.
- Butuh paket OCR Windows yang terpasang (Indonesia atau English). Tanpa paket,
  file tetap menjadi paket partial dengan peringatan `OCR_UNAVAILABLE` dan
  `NO_TEXT`.
- Ukuran gambar, format, bahasa OCR, dan status ekstraksi dicatat di
  `metadata/image.json`. Peringatan `OCR_APPLIED` muncul karena OCR dapat salah.
- WebP butuh codec WebP Windows. Jika codec tidak tersedia, konversi gagal
  dengan kode `invalid_image`.

## Batas umum

- Ukuran input maksimum 64 MiB.
- Mode konversi selalu `smart`. Pemilih mode Fast/Smart/Complete dan opsi
  ekstraksi per bagian belum ada.
- Tombol Tambah folder memindai subfolder sampai 5000 file. Symlink dan folder
  paket lama (berisi `manifest.json` paket dan `README.md`) dilewati.
- File `.doc` butuh LibreOffice lokal. Tanpa LibreOffice, file ditolak dengan
  pesan yang jelas. Setiap konversi `.doc` memakai profil LibreOffice sementara.
- Macro tidak dibaca atau dijalankan.
- Gambar dan tautan remote tidak diunduh.
- File Office dan ODT yang dilindungi password ditolak sebelum konversi
  dengan kode `password_protected` dan pesan yang menyebut format serta cara
  menghapus password. Ini berlaku untuk DOCX, XLSX, PPTX, DOC, XLS, dan ODT.
  Password tidak ditebak, file tidak diubah, dan tidak ada paket yang ditulis.

## Perbaikan dari uji ini

- Daftar bernomor dari style Word (misalnya `List Bullet`) sekarang terbaca.
  Sebelumnya bullet hilang pada DOCX nyata.
- Sel tabel gabungan tidak lagi menggeser sel berikutnya ke kolom yang salah.
- Spasi di sekitar teks tebal/miring tidak lagi menempelkan penanda Markdown
  menjadi `**Tebal*** dan miring*`.
- Data chart PPTX sekarang diekstrak ke `charts/*.json`. Sebelumnya hanya ada
  peringatan, dan isi chart hilang.
- Format angka chart (misalnya `General`) tidak lagi masuk sebagai nilai point.
- Nama kategori chart (misalnya `Q1`, `Q2`) sekarang ikut tersimpan di JSON.
- Chart scatter sekarang menyimpan nilai sumbu X sebagai kategori dan sumbu Y
  sebagai nilai. Sebelumnya daftar seri kosong.
- Catatan kaki dan catatan akhir DOCX sekarang ditulis ke Markdown dengan
  penanda `[^n]`. Sebelumnya hanya ada peringatan dan isi catatan hilang.
- Komentar DOCX sekarang ditulis ke Markdown dengan penanda `[^c1]`, `[^c2]`,
  dan seterusnya. Sebelumnya hanya ada peringatan dan isi komentar hilang.
- Konversi `.doc` sekarang memakai profil LibreOffice sementara tanpa cek update
  dan menunggu file DOCX selesai ditulis. Sebelumnya konversi bisa gagal atau
  menunggu lama saat LibreOffice lain sedang berjalan.
- Tabel bersarang DOCX sekarang diekstrak sebagai teks di dalam sel induk.
  Sebelumnya hanya ada peringatan dan isi tabel hilang.
- Komentar PPTX sekarang ditulis ke bagian `### Comments` pada Markdown slide.
  Sebelumnya hanya ada peringatan dan isi komentar hilang.
- Gambar PDF sekarang diekstrak ke `images/` dan dicatat di
  `metadata/images.json`. Sebelumnya hanya ada peringatan.
- File PNG dan JPG sekarang bisa dikonversi lewat OCR Windows. Sebelumnya
  format ini ditolak.
- File GIF, BMP, TIFF, dan WebP sekarang bisa dikonversi lewat OCR Windows.
  Ukuran pikselnya dicek dari header sebelum decode. Sebelumnya format ini
  ditolak.
- ODT sekarang mengambil catatan kaki/akhir dan mempertahankan nomor daftar
  berurutan. Sebelumnya catatan hilang dan daftar menjadi bullet.
- XLSX sekarang mengambil komentar sel lama dan mengisi shared formula dari
  sel induknya. Sebelumnya hanya ada peringatan.
- UI konversi sekarang menampilkan peringatan per file, punya tombol Buka paket,
  dan bisa menambah file dari folder beserta subfoldernya. Folder paket lama
  dilewati saat memindai folder.
- Gambar RTF PNG/JPEG sekarang diekstrak ke `images/` dengan tautan Markdown.
  Sebelumnya hanya ada peringatan.
- Ukuran gambar PNG/JPG dicek dari header sebelum decode, dan gambar PDF dicek
  sebelum bitmap dibuat. Halaman PDF juga dibatasi sebelum dirender untuk OCR.
- XLSX sekarang mengekstrak conditional formatting (termasuk color scale,
  icon set, data bar, cfvo, warna, dan gaya dxf) ke
  `metadata/conditional_formatting.json`, serta data validation ke
  `metadata/data_validations.json`. Sebelumnya hanya ada peringatan.
- XLSX sekarang mengekstrak definisi pivot table dan metadata cache-nya ke
  `metadata/pivot_tables.json` dan `metadata/workbook.json` per sheet.
  Sebelumnya hanya ada peringatan.
- XLSX sekarang mengekstrak komentar threaded modern beserta balasan, status
  selesai, waktu, mention, dan nama penulis. Fallback komentar legacy untuk
  thread yang sama dilewati agar tidak dobel. Sebelumnya komentar threaded
  dilewati dan hanya ada peringatan.
- XLS sekarang mengekstrak data chart ke `charts/*.json`: tipe, judul, seri,
  referensi rentang sel, serta kategori dan nilai cached dari sel yang
  dirujuk. Sebelumnya hanya ada peringatan dan data chart hilang.
- RTF sekarang mengekstrak catatan kaki/akhir ke `## Footnotes`/`## Endnotes`
  dan mempertahankan nomor serta label daftar. Sebelumnya catatan hilang dan
  daftar menjadi paragraf biasa.
- ODT sekarang mengekstrak komentar/annotasi ke bagian `## Comments` dengan
  penanda `[^c1]`, `[^c2]`, dan seterusnya. Sebelumnya anotasi dibuang dan
  hanya ada peringatan.
- PPTX sekarang mengekstrak komentar threaded modern beserta balasan dan
  status selesai, memakai nama penulis dari `ppt/authors.xml`. Komentar legacy
  yang sama pada slide yang sama dilewati agar tidak dobel. Sebelumnya
  komentar modern dilewati dan hanya ada peringatan.
- RTF sekarang mengekstrak komentar/annotasi ke bagian `## Comments` dengan
  penanda `[^c1]`, `[^c2]`, dan seterusnya serta nama penulis dari
  `atnauthor`. Sebelumnya anotasi dibuang dan hanya ada peringatan.
- HTML sekarang menyalin gambar lokal relatif ke `images/` dan mengganti
  tautannya. Sebelumnya gambar hanya menjadi tautan dan memberi peringatan
  walaupun file ada di folder yang sama.
- XLSX sekarang mengekstrak conditional formatting dan data validation di dalam
  `extLst` (format x14), termasuk formula `xm:f` dan rentang `xm:sqref`.
  Sebelumnya aturan ini hanya memberi peringatan.
- Data chart DOCX sekarang diekstrak ke `charts/*.json` dan ditautkan di
  Markdown. Sebelumnya chart hanya dihitung sebagai objek yang dilewati.
- PDF sekarang menulis tabel sederhana sebagai tabel Markdown. Sebelumnya
  semua tabel menjadi satu baris teks.
- Pengenalan tabel PDF sekarang lebih ketat: butuh minimal tiga baris, sel
  pendek, dan tidak ada tanda teks berlanjut. Teks dua atau tiga kolom tidak
  lagi berubah menjadi tabel Markdown.
- Chart modern Office 2016+ (`cx:chartSpace`) di DOCX, PPTX, dan XLSX sekarang
  diekstrak ke `charts/*.json`. Sebelumnya chart tersimpan kosong tanpa seri.
- Objek tertanam DOCX dan PPTX sekarang disalin ke `embeddings/`, dicatat di
  `metadata/embeddings.json`, dan dikonversi ke `embedded/<n>/` bila formatnya
  didukung. Sebelumnya hanya ada peringatan `EMBEDDED_OBJECTS_SKIPPED` dan isi
  objek hilang.
- Tes objek tertanam kini memakai file DOCX dan PPTX nyata dari Word,
  PowerPoint 2007, dan LibreOffice. Perbaikannya: pratinjau PPTX di
  `mc:Fallback` dan `vmlDrawing` ikut diekstrak; objek `.bin` berisi PDF/XLSX
  atau stream OLE gabungan (`CONTENTS`, `Package`, `Workbook`) dikenali dari
  isinya dan dikonversi.
- Header dan footer DOCX dan ODT sekarang diekstrak ke bagian `## Header` dan
  `## Footer`, termasuk tabel dan gambar. Instruksi field kompleks di DOCX
  tidak lagi ditulis. Sebelumnya header/footer hilang tanpa peringatan.
- Tabel RTF sekarang diekstrak sebagai tabel Markdown, termasuk tabel nyata
  dari Word. Sel gabungan ditulis sebagai sel terpisah dengan peringatan
  `MERGED_CELLS_FLATTENED`. Sebelumnya sel digabung dengan pemisah ` | ` dan
  hanya ada peringatan `TABLES_FLATTENED`.
- Header dan footer RTF sekarang diekstrak ke bagian `## Header` dan
  `## Footer`, termasuk tabel dan gambar, dengan ringkasan jumlah header dan
  footer. Header/footer yang identik hanya ditulis sekali. Sebelumnya bagian
  ini dibuang tanpa peringatan.
- Objek tertanam RTF sekarang diekstrak dari data OLE `objdata` ke
  `embeddings/` dan `embedded/<n>/` bila formatnya didukung, termasuk objek
  Excel nyata dari Word. Sebelumnya hanya ada peringatan
  `OBJECTS_NOT_EXTRACTED` dan isi objek hilang.
- Teks tebal, miring, dan coret RTF sekarang ditulis dengan penanda Markdown,
  termasuk dari file RTF nyata Word. Sebelumnya format ini dibuang tanpa
  peringatan.
- Teks tebal, miring, dan coret ODT dan PPTX sekarang ditulis dengan penanda
  Markdown, termasuk dari file ODT hasil LibreOffice dan PPTX nyata
  PowerPoint. Sebelumnya ODT membuang semua format dan PPTX hanya menulis
  tebal.
- XLS sekarang mengekstrak sel gabungan dan komentar sel ke
  `metadata/workbook.json` dan `metadata/comments.json`, termasuk dari file
  XLS nyata Excel. Sebelumnya keduanya hanya disebut di peringatan
  `LEGACY_XLS_LIMITS`.
- Teks kotak teks RTF sekarang diekstrak sebagai paragraf, termasuk dari file
  RTF nyata Word. Properti bentuk dan teks fallback tidak ikut masuk. Sebelumnya
  isi kotak teks hilang tanpa peringatan.
- Objek tertanam ODT sekarang diekstrak dari `draw:object-ole` dan
  `draw:object` ke `embeddings/` dan `embedded/<n>/`, termasuk spreadsheet ODF
  dan PDF nyata hasil konversi LibreOffice. Sebelumnya objek hilang tanpa
  peringatan.
- Teks SmartArt DOCX dan PPTX sekarang diekstrak dari `dgm:dataModel` ke
  Markdown, termasuk file nyata PowerPoint dan python-docx. Titik tata letak
  tidak ikut ditulis. Sebelumnya teks SmartArt hilang tanpa peringatan.
- Format tampilan sel XLS sekarang diekstrak, termasuk angka dengan nol di
  depan, pemisah ribuan, persen, mata uang, tanggal, dan sel formula,
  termasuk dari file XLS nyata Excel. Sebelumnya nilai angka ditulis mentah dan
  format tampilan hanya disebut di peringatan `LEGACY_XLS_LIMITS`.
- Sel tabel gabungan ODT sekarang ditulis datar dengan peringatan
  `MERGED_CELLS_FLATTENED`, sama seperti DOCX, PPTX, dan RTF, termasuk dari file
  ODT nyata LibreOffice. Sebelumnya sel gabungan ditulis tanpa peringatan.
- Daftar format lama RTF (`\pn`) sekarang diekstrak, termasuk bullet, angka,
  huruf, Romawi, nomor mulai, dan daftar tanpa grup `pntext`. Sebelumnya
  kelompok `\pn` dilewati dan hanya memberi peringatan
  `LIST_NUMBERING_NOT_EXTRACTED`.
- Gambar PNG dan JPEG XLS sekarang diekstrak ke `images/` dan dicatat di
  `metadata/workbook.json`, termasuk dari file XLS nyata Excel. Sebelumnya
  gambar hanya disebut di peringatan `LEGACY_XLS_LIMITS`.
- Baris tabel ODT di dalam wadah baris header, body, dan footer sekarang ikut
  diekstrak sesuai urutannya, termasuk baris judul berulang dari LibreOffice.
  Sebelumnya baris di dalam wadah itu hilang tanpa peringatan.
- Format daftar berurutan ODT untuk huruf kecil, huruf besar, Romawi kecil, dan
  Romawi besar sekarang dipertahankan, termasuk dari file ODT nyata
  LibreOffice. Sebelumnya format itu ditulis sebagai angka desimal dengan
  peringatan `LIST_FORMAT_SIMPLIFIED`.
- Tabel bersarang ODT sekarang ditulis sebagai teks di dalam sel induk dengan
  peringatan `NESTED_TABLE_FLATTENED`, termasuk dari file ODT nyata
  LibreOffice. Sebelumnya isi tabel bersarang hilang tanpa peringatan.
- Daftar bernomor ODT sekarang mempertahankan prefix dan suffix label dari
  `style:num-prefix`/`style:num-suffix` serta `loext:num-list-format`,
  termasuk dari file ODT nyata LibreOffice. Sebelumnya hanya label nomor dengan
  titik yang ditulis.
- Daftar berurutan DOCX sekarang mempertahankan format huruf dan Romawi, nilai
  mulai, serta prefix dan suffix dari `w:lvlText`, termasuk daftar bertingkat,
  dari file DOCX nyata LibreOffice. Format yang belum didukung ditulis dengan
  angka desimal dan diberi peringatan `LIST_FORMAT_SIMPLIFIED`. Sebelumnya
  semua butir daftar berurutan ditulis dengan label `1.`.
- Tautan PDF sekarang diekstrak ke bagian `## Links` dengan teks tautan, URL,
  atau tujuan halaman lain di dokumen yang sama. Sebelumnya tautan dibuang
  tanpa peringatan.
- Hyperlink PPTX sekarang diekstrak ke `[teks](url)` untuk URL eksternal dan
  `[teks](#slide-N)` untuk slide lain, termasuk di sel tabel. Sebelumnya
  tautan dibuang dan hanya teksnya yang tersisa.
- Hyperlink RTF sekarang diekstrak ke `[teks](url)` untuk URL `http`, `https`,
  dan `mailto`, termasuk label tebal dan tautan dari file RTF nyata
  LibreOffice. Sebelumnya tautan dibuang dan hanya teksnya yang tersisa.
- Outline/bookmark PDF sekarang diekstrak ke bagian `## Outline` dengan tautan
  ke halaman atau URL, termasuk outline bertingkat dari file PDF nyata
  LibreOffice. Sebelumnya outline dibuang tanpa peringatan.
- Hyperlink XLS sekarang diekstrak dari record `HLINK` ke `content.md` bagian
  `## Hyperlinks` dan ke `metadata/hyperlinks.json` serta
  `metadata/workbook.json`, termasuk URL, `mailto`, tautan internal, dan
  rentang sel dari file XLS nyata Excel. Sebelumnya target hyperlink dibuang
  tanpa peringatan.
- Hyperlink DOCX sekarang diekstrak dari `w:hyperlink` dan field `HYPERLINK`
  untuk URL eksternal, `mailto`, dan tautan internal ke bookmark, termasuk dari
  file DOCX nyata Word. Tautan yang gagal memberi peringatan
  `LINKS_NOT_EXTRACTED`. Sebelumnya hanya URL `http`/`https` yang diambil dan
  tautan gagal dibuang tanpa peringatan.
- Hyperlink XLSX sekarang ditulis ke `content.md` bagian `## Hyperlinks` dan
  ke `metadata/hyperlinks.json`, termasuk `mailto`, tautan internal dari
  atribut `location`, dan rentang sel dari file XLSX nyata Excel. Tautan yang
  gagal memberi peringatan `HYPERLINKS_NOT_EXTRACTED`. Sebelumnya hyperlink
  hanya dicatat di `metadata/workbook.json` tanpa bagian Markdown, sedangkan
  tautan internal dan tautan gagal diabaikan tanpa peringatan.
- Catatan pembicara PPTX sekarang mempertahankan teks tebal, miring, dan
  coret serta hyperlink `http`, `https`, `mailto`, dan tautan ke slide lain,
  termasuk dari file PPTX nyata PowerPoint. Tautan yang gagal memberi
  peringatan `LINKS_NOT_EXTRACTED`. Sebelumnya catatan hanya diambil sebagai
  teks polos tanpa tautan.
- Komentar DOCX, ODT, dan RTF sekarang menulis tanggal dan status selesai,
  misalnya `[^c1]: Ana (2026-12-28T11:24:00Z): isi` dan
  `[^c1]: Ana [resolved] (2026-12-28T11:24:00Z): isi`, termasuk dari file DOCX
  dan RTF nyata Word serta ODT nyata LibreOffice. Instruksi field di komentar
  DOCX nyata juga tidak lagi ikut masuk. Sebelumnya tanggal dan status selesai
  dibuang.
- File Office dan ODT yang dilindungi password sekarang ditolak dengan pesan
  yang jelas dan kode `password_protected`, termasuk file DOCX, XLSX, PPTX,
  DOC, dan XLS nyata Word, Excel, dan PowerPoint. Sebelumnya file DOCX, XLSX,
  dan PPTX gagal sebagai binary input atau gagal dibaca, sedangkan DOC, XLS,
  dan ODT gagal tanpa pesan password.
