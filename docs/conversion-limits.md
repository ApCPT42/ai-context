# Batas konversi File Conversion 4LLM

Hasil uji nyata pada 14 Desember 2026 di Windows x64. File uji dibuat dengan
python-docx, XlsxWriter, python-pptx, dan ekspor PDF LibreOffice. Semua file
memakai isi yang umum dipakai orang: heading, teks tebal/miring, daftar, tabel,
gambar, angka, tanggal, formula, chart, dan catatan pembicara.

## Hasil uji

| Format | Isi uji | Status | Peringatan |
| --- | --- | --- | --- |
| DOCX | Heading, teks tebal/miring, 2 butir daftar, tabel dengan sel gabungan, gambar | Partial | `MERGED_CELLS_FLATTENED` |
| PDF | 1 halaman dari DOCX, teks, tabel, gambar | Partial | `IMAGES_NOT_EXTRACTED` |
| XLSX | 2 sheet terlihat, 1 sheet tersembunyi, angka, tanggal, 4 formula, gambar, chart | Partial | `CHART_RENDER_UNAVAILABLE` |
| PPTX | 3 slide, bullet, tabel, gambar, catatan pembicara, chart | Partial | `CHART_RENDER_UNAVAILABLE` |

Status `Partial` berarti teks dan data utama sudah ada, tetapi sebagian isi
tidak diekstrak. Peringatan ditulis di `manifest.json` dan `README.md` di dalam
setiap paket.

## Batas DOCX

- Sel tabel gabungan ditulis sebagai sel terpisah. Kolom berikutnya tetap pada
  posisinya, dan sel gabungan menjadi sel kosong. Peringatan:
  `MERGED_CELLS_FLATTENED`.
- Catatan kaki dan catatan akhir diekstrak ke bagian `## Footnotes` dan
  `## Endnotes`. Setiap catatan memakai penanda `[^n]` pada teks dan baris
  `[^n]: isi` di bagian akhir. Catatan tanpa rujukan di teks tidak diekstrak
  dan diberi peringatan `NOTES_NOT_EXTRACTED`.
- Komentar diekstrak ke bagian `## Comments`. Setiap komentar memakai penanda
  `[^c1]`, `[^c2]`, dan seterusnya pada teks, dengan baris
  `[^c1]: Nama: isi` di bagian akhir. Komentar tanpa rujukan di teks tidak
  diekstrak dan diberi peringatan `COMMENTS_NOT_EXTRACTED`.
- Tabel bersarang ditulis sebagai teks di dalam sel induk. Baris dipisah
  `<br>` dan sel dipisah `\|` (pipe yang di-escape). Struktur tabel bersarang
  tidak dipertahankan. Peringatan: `NESTED_TABLE_FLATTENED`.
- Macro dan objek tertanam tidak diekstrak. Peringatan sesuai jenisnya.
- Gambar disalin ke `images/`. Teks alternatif dipakai bila ada.

## Batas PDF

- Hanya teks per halaman yang diambil (`## Page 1`, `## Page 2`, dan seterusnya).
- Gambar tidak diekstrak. Peringatan: `IMAGES_NOT_EXTRACTED`.
- Tata letak tabel dan kolom tidak dipertahankan. Sel tabel menjadi satu baris
  teks, misalnya `Wilayah Kuartal Nilai`.
- Halaman tanpa lapisan teks (scan) butuh paket OCR Windows yang terpasang.

## Batas XLSX

- Data chart disimpan di `charts/*.json`, termasuk kategori dan nilai cached.
  Gambar chart tidak dirender. Peringatan: `CHART_RENDER_UNAVAILABLE`.
- Formula memakai nilai cached di file. File yang tidak menyimpan nilai cached
  (misalnya hasil library) menampilkan `0`.
- Sheet tersembunyi tetap diekstrak. Statusnya ditulis sebagai
  `"state": "hidden"` di `metadata/workbook.json`.
- Angka mengikuti format tampilan Excel, misalnya `"1,200.50"`. Tanggal memakai
  ISO 8601, misalnya `2027-01-15`.
- ID dengan nol di depan tetap teks, misalnya `00001`.

## Batas PPTX

- Data chart disimpan di `charts/*.json`: tipe, judul, seri, kategori cached,
  dan nilai cached. Gambar chart tidak dirender. Peringatan:
  `CHART_RENDER_UNAVAILABLE`.
- Chart yang tidak dapat dibaca ditandai `CHARTS_NOT_EXTRACTED`. Teks di slide
  tetap ada.
- Komentar slide diekstrak ke bagian `### Comments`, dengan format
  `- Nama: isi`. Komentar dengan format yang belum didukung tetap diberi
  peringatan `COMMENTS_NOT_EXTRACTED`.
- Teks, bullet, tabel, gambar, dan catatan pembicara diekstrak.
- Satu file Markdown ditulis per slide di `slides/`.

## Batas umum

- Ukuran input maksimum 64 MiB.
- File `.doc` butuh LibreOffice lokal. Tanpa LibreOffice, file ditolak dengan
  pesan yang jelas. Setiap konversi `.doc` memakai profil LibreOffice sementara.
- Macro tidak dibaca atau dijalankan.
- Gambar dan tautan remote tidak diunduh.
- File Office yang dilindungi password belum diuji.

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
