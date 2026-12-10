<script setup lang="ts">
import SqlExportPanel from "../components/SqlExportPanel.vue";
</script>

<template>
  <section>
    <header class="page-header">
      <h1>SQL Query Exporter</h1>
      <p>Jalankan satu query read-only dan ekspor hasilnya tanpa menahan seluruh data di memori.</p>
    </header>

    <p class="notice">
      Tahap ini mendukung SQLite dari file yang Anda pilih. Oracle 11.2 sudah dirancang, tetapi
      belum diuji (not verified). Password tidak disimpan dan tidak dikirim lewat argumen proses.
    </p>

    <SqlExportPanel />

    <div class="panel">
      <h2>Format hasil</h2>
      <ul>
        <li>CSV: UTF-8 dengan BOM, pemisah koma, NULL sebagai kolom kosong</li>
        <li>XLSX: sheet <code>Hasil Query</code> dan sheet <code>Query</code></li>
        <li>JSON: array objek, angka desimal disimpan sebagai string</li>
      </ul>
    </div>
  </section>
</template>
