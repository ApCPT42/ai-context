<template>
  <section>
    <header class="page-header">
      <h1>SQL Query Exporter</h1>
      <p>Jalankan satu query read-only dan ekspor hasilnya tanpa menahan seluruh data di memori.</p>
    </header>

    <p class="notice">Tahap ini baru kerangka aplikasi. Worker SQL belum terhubung.</p>

    <div class="panel">
      <h2>Format hasil</h2>
      <ul>
        <li>CSV: UTF-8 dengan BOM, pemisah koma, NULL sebagai kolom kosong</li>
        <li>XLSX: sheet <code>Hasil Query</code> dan sheet <code>Query</code></li>
        <li>JSON: array objek, angka desimal disimpan sebagai string</li>
      </ul>
    </div>

    <div class="panel">
      <h2>Database</h2>
      <ul>
        <li>Oracle Database 11g Release 2 dengan Instant Client 19 (Thick mode)</li>
        <li>SQLite untuk demo dan pengujian otomatis</li>
        <li>Akun database harus punya hak baca saja</li>
      </ul>
    </div>
  </section>
</template>
