<script setup lang="ts">
import { onMounted, ref } from "vue";
import TaskPanel from "../components/TaskPanel.vue";
import { docEngineAvailable } from "../services/ipc";

const docEngineMissing = ref(false);

onMounted(async () => {
  try {
    docEngineMissing.value = !(await docEngineAvailable());
  } catch {
    docEngineMissing.value = false;
  }
});
</script>

<template>
  <section>
    <header class="page-header">
      <h1>File Conversion 4LLM</h1>
      <p>Ubah dokumen menjadi paket konteks AI: Markdown, tabel CSV, gambar, dan manifest.</p>
    </header>

    <p class="notice">
      Tahap ini mengonversi TXT, Markdown, SQL, HTML, PDF, DOC, DOCX, PPTX, RTF, ODT, CSV, JSON, XML, XLSX, XLS, PNG, JPG, GIF, BMP, TIFF, dan WebP. Konversi berjalan lokal, dan
      file sumber tidak diubah. Folder output boleh di mana saja, di drive mana pun. Satu file
      yang gagal tidak menghentikan file lain; setiap file mendapat status sukses, partial, atau
      gagal.
    </p>

    <p v-if="docEngineMissing" class="notice engine-missing">
      LibreOffice tidak ditemukan. File <code>.doc</code> tidak dapat dikonversi. Instal LibreOffice,
      atau simpan file sebagai <code>.docx</code>.
    </p>

    <TaskPanel />

    <div class="panel">
      <h2>Format yang didukung sekarang</h2>
      <ul>
        <li>TXT, Markdown, dan SQL menjadi <code>content.md</code></li>
        <li>HTML menjadi Markdown, dengan tabel dan tautan gambar</li>
        <li>PDF menjadi Markdown per halaman, dengan gambar di <code>images/</code>; halaman scan memakai OCR Windows lokal dengan bahasa yang dipilih</li>
        <li>PNG, JPG, GIF, BMP, TIFF, dan WebP menjadi Markdown lewat OCR Windows lokal dengan bahasa yang dipilih</li>
        <li>DOCX menjadi Markdown, dengan heading, tabel, catatan kaki, komentar, dan gambar</li>
        <li>RTF dan ODT menjadi Markdown, dengan heading, daftar, tabel, dan gambar; ODT juga mengambil catatan kaki, catatan akhir, dan nomor daftar berurutan</li>
        <li>PPTX menjadi Markdown per slide di <code>slides/</code>, dengan catatan pembicara</li>
        <li>CSV menjadi tabel bersih di <code>tables/</code></li>
        <li>JSON menjadi <code>metadata/data.json</code>, plus tabel bila isinya array objek datar</li>
        <li>XML menjadi <code>metadata/source.xml</code>, pohon elemen, dan tabel bila barisnya berulang</li>
        <li>DOC memakai LibreOffice lokal untuk membuat DOCX, lalu memakai jalur DOCX yang sama</li>
        <li>XLSX menjadi CSV per sheet, plus metadata workbook, formula (termasuk shared formula), komentar sel, gambar, dan data chart</li>
        <li>XLS menjadi CSV per sheet dan metadata workbook; batas ekstraksi legacy diberi warning</li>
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
