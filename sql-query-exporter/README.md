# Ekspor query SQL dengan Python

Program ini menjalankan satu query dari `query.txt` dan menyimpan hasilnya ke `output/` dalam format CSV, Excel, atau JSON. Semua file konfigurasi berada di satu folder proyek.

## Menjalankan di Windows

1. Ekstrak ZIP dan pastikan Python 3.11 atau lebih baru tersedia melalui `py` atau `python`.
2. Klik dua kali `run.bat`. Saat pertama dijalankan, file ini membuat `.venv`, memasang dependensi dari PyPI, lalu menyalin `.env.example` ke `.env` jika diperlukan.
3. Pilih `1` untuk CSV, `2` untuk Excel (`.xlsx`), atau `3` untuk JSON. Konfigurasi bawaan memakai SQLite di memori.
4. Buka folder `output/` untuk mengambil file. Nama file memuat waktu ekspor dan kode unik.

> **Demo SQLite hanya berjalan jika `query.txt` cocok dengan database di `DATABASE_URL`.** `.env.example` memakai SQLite di memori, sedangkan `query.txt` saat ini berisi SQL Oracle, jadi ekspor akan gagal. Untuk demo, isi `query.txt` dengan SQL yang cocok untuk SQLite, misalnya `SELECT 1 AS ID;`. Untuk data sungguhan, ubah `DATABASE_URL` ke database Anda dan isi `query.txt` dengan query untuk database itu.

Terminal menampilkan indikator saat query berjalan dan saat program mengambil serta menulis hasil. Selama ekspor, jumlah baris bertambah setiap kali baris selesai diproses. **Total runtime** dihitung mulai dari pemanggilan query setelah koneksi terbuka sampai file selesai disimpan.

## Menggunakan database sendiri

1. Ubah `DATABASE_URL` di `.env`. File `.env.example` menyediakan contoh yang bisa disalin.
2. Ganti isi `query.txt` dengan satu `SELECT` atau `WITH ... SELECT`. Simpan sebagai UTF-8. Program menerima satu titik koma di akhir query.
3. Jalankan lagi `run.bat` dan pilih format hasil.

### Contoh untuk Oracle Database 11g Release 2 (11.2)

Gunakan Oracle Instant Client Basic 19 dengan arsitektur yang sama dengan Python. Isi `ORACLE_CLIENT_DIR` dengan folder yang berisi `oci.dll`. Pengaturan ini mengaktifkan Thick mode. Samakan host, port, dan pilihan Service Name atau SID dengan konfigurasi koneksi di DBeaver.

**Service Name**

```dotenv
DATABASE_URL=oracle+oracledb://USERNAME:PASSWORD@HOST:1521/?service_name=SERVICE_NAME
ORACLE_CLIENT_DIR='C:\oracle\instantclient_19_xx'
```

**SID**

```dotenv
DATABASE_URL=oracle+oracledb://USERNAME:PASSWORD@HOST:1521/SID
ORACLE_CLIENT_DIR='C:\oracle\instantclient_19_xx'
```

Ganti query demo dengan query Oracle. Untuk uji awal, gunakan `SELECT 1 AS ID FROM DUAL;`. Jika username atau password mengandung karakter khusus, tulis dalam format URL encoding, misalnya `@` menjadi `%40` dan `#` menjadi `%23`.

Untuk database lain, gunakan URL SQLAlchemy dan pasang driver yang sesuai di `.venv`. Referensi [Oracle Instant Client dan kompatibilitas](https://python-oracledb.readthedocs.io/en/v3.4.0/user_guide/installation.html#supported-oracle-database-versions) dan [format URL SQLAlchemy](https://docs.sqlalchemy.org/en/20/core/engines.html#database-urls).

## Format hasil

| Pilihan | Hasil |
| --- | --- |
| `1` CSV | UTF-8 dengan BOM dan pemisah koma. `NULL` ditulis sebagai kolom kosong. |
| `2` Excel | File `.xlsx` dengan dua sheet. Sheet `Hasil Query` berisi header (baris pertama dibekukan) dan data; sheet `Query` berisi teks SQL yang dijalankan. Angka berpresisi tinggi disimpan sebagai teks untuk menjaga digitnya. |
| `3` JSON | Array objek dengan nama kolom sebagai key. Beri alias unik pada setiap kolom. `NULL` menjadi `null` dan nilai desimal ditulis sebagai string untuk menjaga presisi. |

Tanggal dan waktu diekspor sebagai teks ISO 8601. File `.env`, `.venv/`, dan hasil ekspor sudah dimasukkan ke `.gitignore`.
