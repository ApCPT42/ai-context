<template>
  <section>
    <header class="page-header">
      <h1>File Conversion 4LLM</h1>
      <p>Ubah dokumen menjadi paket konteks AI: Markdown, tabel CSV, gambar, dan manifest.</p>
    </header>

    <p class="notice">Tahap ini baru kerangka aplikasi. Mesin konversi belum terhubung.</p>

    <div class="panel">
      <h2>Format yang direncanakan</h2>
      <ul>
        <li>PDF, DOCX, PPTX, dan HTML menjadi Markdown</li>
        <li>XLSX dan XLS: CSV per sheet, formula, chart, gambar, metadata</li>
        <li>XML, RTF, dan ODT dengan status jujur bila ada bagian yang tidak terbaca</li>
      </ul>
    </div>

    <div class="panel">
      <h2>Paket output</h2>
      <ul>
        <li><code>content.md</code>, <code>manifest.json</code>, dan <code>README.md</code></li>
        <li>Folder <code>tables/</code>, <code>images/</code>, <code>charts/</code>, <code>metadata/</code> sesuai isi dokumen</li>
        <li>File sumber tidak diubah, dan file output tidak menimpa file lama</li>
      </ul>
    </div>
  </section>
</template>
