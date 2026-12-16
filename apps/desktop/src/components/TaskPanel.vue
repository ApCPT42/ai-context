<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from "vue";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import {
  describeIpcError,
  describePhase,
  installedOcrPacks,
  openResult,
  pickDirectory,
  pickFiles,
  revealResult,
  scanConversionSources,
  type FileOutcome,
  type FileStatus,
  type OcrLanguage,
  type OcrPack,
} from "../services/ipc";
import { useTask } from "../composables/useTask";

const SUPPORTED_EXTENSIONS = [
  "txt",
  "md",
  "markdown",
  "sql",
  "csv",
  "json",
  "xml",
  "html",
  "htm",
  "pdf",
  "doc",
  "docx",
  "pptx",
  "xlsx",
  "xls",
  "rtf",
  "odt",
  "png",
  "jpg",
  "jpeg",
  "gif",
  "bmp",
  "tif",
  "tiff",
  "webp",
];

const OCR_LANGUAGES: ReadonlyArray<{ value: OcrLanguage; label: string }> = [
  { value: "id", label: "Indonesia" },
  { value: "en", label: "English" },
];

const outputDir = ref("");
const sources = ref<string[]>([]);
const ocrLanguage = ref<OcrLanguage | "">("");
const ocrPacks = ref<OcrPack[]>([]);
const ocrPacksLoading = ref(true);
const ocrPacksError = ref("");
const dropZone = ref<HTMLElement | null>(null);
const dropActive = ref(false);
const dropNotice = ref("");
const {
  taskId,
  status,
  phase,
  percent,
  rows,
  totalRows,
  elapsedMs,
  errorText,
  files,
  busy,
  barWidth,
  start,
  cancel,
} = useTask("conversion");

const needsOcrSources = computed(() =>
  sources.value.some((path) => /\.(pdf|png|jpe?g|gif|bmp|tiff?|webp)$/i.test(path)),
);

const ocrOptions = computed(() =>
  OCR_LANGUAGES.map((option) => {
    const tags = ocrPacks.value
      .filter((pack) => pack.language === option.value)
      .map((pack) => pack.tag);
    return { ...option, tags, installed: tags.length > 0 };
  }),
);

const installedOcrSummary = computed(() =>
  ocrOptions.value
    .filter((option) => option.installed)
    .map((option) => `${option.label} (${option.tags.join(", ")})`)
    .join(", "),
);

const ocrBlocked = computed(
  () => needsOcrSources.value && !ocrPacksLoading.value && ocrLanguage.value === "",
);

const ready = computed(
  () =>
    !busy.value &&
    outputDir.value.trim() !== "" &&
    sources.value.length > 0 &&
    !(
      needsOcrSources.value &&
      (ocrPacksLoading.value || ocrLanguage.value === "")
    ),
);

const successCount = computed(
  () => files.value.filter((file) => file.status === "success").length,
);
const partialCount = computed(
  () => files.value.filter((file) => file.status === "partial").length,
);
const failedCount = computed(
  () => files.value.filter((file) => file.status === "failed").length,
);

const statusText = computed(() => {
  switch (status.value) {
    case "running":
      return "Berjalan";
    case "cancelling":
      return "Membatalkan";
    case "succeeded":
      if (failedCount.value > 0) {
        return "Selesai dengan file gagal";
      }
      return partialCount.value > 0 ? "Selesai dengan peringatan" : "Selesai";
    case "cancelled":
      return "Dibatalkan";
    case "failed":
      return "Gagal";
    case "queued":
      return "Menunggu";
    default:
      return "Belum mulai";
  }
});

const resultText = computed(() => {
  if (files.value.length === 0) {
    return "";
  }
  const parts = [`${successCount.value} sukses`];
  if (partialCount.value > 0) {
    parts.push(`${partialCount.value} partial`);
  }
  if (failedCount.value > 0) {
    parts.push(`${failedCount.value} gagal`);
  }
  const summary = `${files.value.length} file: ${parts.join(", ")}.`;
  if (failedCount.value > 0) {
    return `Selesai dengan peringatan. ${summary} File yang gagal tidak menulis paket; alasannya ada di daftar.`;
  }
  if (partialCount.value > 0) {
    return `Selesai dengan peringatan. ${summary} Periksa README.md di paket partial.`;
  }
  return `Selesai. ${summary}`;
});

function fileStatusLabel(status: FileStatus): string {
  switch (status) {
    case "success":
      return "Sukses";
    case "partial":
      return "Partial";
    case "failed":
      return "Gagal";
  }
}

function baseName(path: string): string {
  const parts = path.split(/[\\/]/);
  return parts[parts.length - 1] || path;
}

function isSupportedFile(path: string): boolean {
  const name = baseName(path).toLowerCase();
  const dot = name.lastIndexOf(".");
  return dot > 0 && SUPPORTED_EXTENSIONS.includes(name.slice(dot + 1));
}

function addPaths(paths: string[]) {
  for (const path of paths) {
    if (!sources.value.includes(path)) {
      sources.value.push(path);
    }
  }
}

/// The native drop position is in physical pixels; the DOM rect is in CSS pixels.
function dropInside(position: { x: number; y: number }): boolean {
  const zone = dropZone.value;
  if (!zone) {
    return false;
  }
  const scale = window.devicePixelRatio || 1;
  const x = position.x / scale;
  const y = position.y / scale;
  const rect = zone.getBoundingClientRect();
  return x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom;
}

function addDropped(paths: string[]) {
  const supported = paths.filter(isSupportedFile);
  const skipped = paths.length - supported.length;
  dropNotice.value =
    skipped > 0
      ? `${skipped} file dilewati karena formatnya tidak didukung atau berupa folder.`
      : "";
  addPaths(supported);
}

async function reveal(file: FileOutcome) {
  if (!file.artifact) {
    return;
  }
  errorText.value = "";
  try {
    await revealResult(file.artifact);
  } catch (error) {
    errorText.value = describeIpcError(error);
  }
}

async function openPackage(file: FileOutcome) {
  if (!file.artifact) {
    return;
  }
  errorText.value = "";
  try {
    await openResult(file.artifact);
  } catch (error) {
    errorText.value = describeIpcError(error);
  }
}

async function addFolder() {
  errorText.value = "";
  dropNotice.value = "";
  try {
    const folder = await pickDirectory("Pilih folder sumber");
    if (!folder) {
      return;
    }
    const scan = await scanConversionSources(folder);
    addPaths(scan.files);
    const parts: string[] = [];
    if (scan.files.length > 0) {
      parts.push(`${scan.files.length} file ditemukan di folder dan subfoldernya.`);
    } else {
      parts.push("Tidak ada file yang didukung di folder itu.");
    }
    if (scan.skipped > 0) {
      parts.push(`${scan.skipped} file atau folder dilewati.`);
    }
    if (scan.truncated) {
      parts.push("Batas 5000 file tercapai; sebagian folder belum diperiksa.");
    }
    dropNotice.value = parts.join(" ");
  } catch (error) {
    errorText.value = describeIpcError(error);
  }
}

async function chooseFolder() {
  errorText.value = "";
  try {
    const selected = await pickDirectory("Pilih folder output");
    if (selected) {
      outputDir.value = selected;
    }
  } catch (error) {
    errorText.value = describeIpcError(error);
  }
}

async function addFiles() {
  errorText.value = "";
  dropNotice.value = "";
  try {
    const selected = await pickFiles("Pilih file untuk dikonversi", SUPPORTED_EXTENSIONS);
    addPaths(selected);
  } catch (error) {
    errorText.value = describeIpcError(error);
  }
}

function removeSource(path: string) {
  sources.value = sources.value.filter((item) => item !== path);
}

async function loadOcrPacks() {
  ocrPacksLoading.value = true;
  ocrPacksError.value = "";
  try {
    ocrPacks.value = await installedOcrPacks();
    const installed = new Set(ocrPacks.value.map((pack) => pack.language));
    if (!ocrLanguage.value || !installed.has(ocrLanguage.value)) {
      if (installed.has("id")) {
        ocrLanguage.value = "id";
      } else if (installed.has("en")) {
        ocrLanguage.value = "en";
      } else {
        ocrLanguage.value = "";
      }
    }
  } catch (error) {
    ocrPacks.value = [];
    ocrLanguage.value = "";
    ocrPacksError.value = describeIpcError(error);
  } finally {
    ocrPacksLoading.value = false;
  }
}

let stopDragDrop: (() => void) | null = null;
let unmounted = false;

async function listenForDrops() {
  try {
    const stop = await getCurrentWebview().onDragDropEvent((event) => {
      const payload = event.payload;
      if (payload.type === "leave") {
        dropActive.value = false;
        return;
      }

      const inside = dropInside(payload.position);
      if (payload.type === "drop") {
        dropActive.value = false;
        if (inside && !busy.value) {
          addDropped(payload.paths);
        }
        return;
      }
      dropActive.value = inside && !busy.value;
    });
    if (unmounted) {
      stop();
    } else {
      stopDragDrop = stop;
    }
  } catch {
    // The file picker still works when drag and drop is unavailable.
  }
}

onMounted(() => {
  void loadOcrPacks();
  void listenForDrops();
});

onUnmounted(() => {
  unmounted = true;
  stopDragDrop?.();
});

async function run() {
  if (needsOcrSources.value && !ocrLanguage.value) {
    return;
  }
  await start({
    output_dir: outputDir.value.trim(),
    sources: [...sources.value],
    label: "conversion",
    ...(ocrLanguage.value ? { ocr_language: ocrLanguage.value } : {}),
  });
}
</script>

<template>
  <div class="panel">
    <h2>Konversi file</h2>
    <p class="panel-note">
      Pilih file TXT, Markdown, SQL, HTML, PDF, DOC, DOCX, PPTX, RTF, ODT, CSV, JSON, XML, XLSX, XLS, PNG, JPG, GIF, BMP, TIFF, atau WebP. Setiap file menjadi satu paket di folder
      output. File sumber tidak diubah, dan paket lama tidak ditimpa. OCR hanya dipakai untuk halaman PDF tanpa teks dan untuk gambar. Pakai Tambah folder untuk mengambil file dari folder beserta subfoldernya.
    </p>

    <div
      ref="dropZone"
      class="drop-zone"
      :class="{ 'drop-zone-active': dropActive }"
      role="region"
      aria-label="Area tarik dan lepas file"
    >
      <span class="drop-zone-title">Tarik file ke sini</span>
      <span>Atau pakai tombol Tambah file.</span>
    </div>
    <p v-if="dropNotice" class="panel-note warning-text" aria-live="polite">
      {{ dropNotice }}
    </p>

    <div class="field">
      <button
        type="button"
        class="button"
        :disabled="busy"
        @click="addFiles"
      >
        Tambah file
      </button>
      <button
        type="button"
        class="button"
        :disabled="busy"
        @click="addFolder"
      >
        Tambah folder
      </button>
      <span class="field-label">{{ sources.length }} file dipilih</span>
    </div>

    <ul v-if="sources.length" class="file-list">
      <li v-for="path in sources" :key="path">
        <span class="file-name">{{ baseName(path) }}</span>
        <span class="file-path">{{ path }}</span>
        <button
          type="button"
          class="button button-small"
          :disabled="busy"
          :aria-label="`Hapus ${baseName(path)}`"
          @click="removeSource(path)"
        >
          Hapus
        </button>
      </li>
    </ul>
    <p v-else class="panel-note">Belum ada file yang dipilih.</p>

    <div class="field">
      <input
        v-model="outputDir"
        class="path-input"
        type="text"
        placeholder="Folder output belum dipilih"
        aria-label="Folder output"
        :disabled="busy"
      />
      <button type="button" class="button" :disabled="busy" @click="chooseFolder">
        Pilih folder
      </button>
    </div>

    <div class="field">
      <label class="inline-field">
        Bahasa OCR PDF dan gambar
        <select
          v-model="ocrLanguage"
          class="select"
          :disabled="busy || ocrPacksLoading || ocrPacks.length === 0"
        >
          <option value="" disabled>
            {{ ocrPacksLoading ? "Memeriksa paket..." : "Tidak ada paket OCR" }}
          </option>
          <option
            v-for="option in ocrOptions"
            :key="option.value"
            :value="option.value"
            :disabled="!option.installed"
          >
            {{ option.label }} -
            {{ option.installed ? `terpasang (${option.tags.join(", ")})` : "tidak terpasang" }}
          </option>
        </select>
      </label>
    </div>
    <p class="panel-note" aria-live="polite">
      <template v-if="ocrPacksLoading">Memeriksa paket OCR Windows...</template>
      <template v-else-if="installedOcrSummary">
        Paket OCR terpasang: {{ installedOcrSummary }}. Bahasa yang dipilih dipakai untuk halaman PDF
        tanpa teks dan untuk gambar.
      </template>
      <template v-else>Tidak ada paket OCR Windows terpasang.</template>
    </p>
    <p v-if="ocrPacksError" class="error-text">
      Gagal memeriksa paket OCR: {{ ocrPacksError }}
    </p>
    <p v-if="ocrBlocked" class="panel-note warning-text">
      Pasang paket OCR Windows untuk memulai konversi PDF tanpa teks atau gambar.
    </p>

    <div class="field">
      <button
        type="button"
        class="button button-primary"
        :disabled="!ready"
        @click="run"
      >
        Mulai konversi
      </button>
      <button type="button" class="button" :disabled="!busy" @click="cancel">Batal</button>
    </div>

    <p class="status-line">Status: <strong>{{ statusText }}</strong> · fase: {{ describePhase(phase) }}</p>

    <div
      class="progress"
      role="progressbar"
      :aria-valuenow="percent ?? 0"
      aria-valuemin="0"
      aria-valuemax="100"
    >
      <div class="progress-bar" :style="{ width: barWidth }"></div>
    </div>

    <p class="meta">
      <span>
        File: {{ rows }}<template v-if="totalRows !== null"> / {{ totalRows }}</template>
      </span>
      <span>Waktu: {{ elapsedMs }} ms</span>
      <span>Task ID: {{ taskId ?? "-" }}</span>
    </p>

    <p
      v-if="status === 'succeeded'"
      class="status-line"
      :class="{ 'warning-text': partialCount > 0 || failedCount > 0 }"
    >
      {{ resultText }}
    </p>
    <p v-if="errorText" class="error-text">{{ errorText }}</p>

    <ul v-if="files.length" class="results">
      <li v-for="file in files" :key="file.source" class="result">
        <span class="result-status" :class="`result-${file.status}`">
          {{ fileStatusLabel(file.status) }}
        </span>
        <div class="result-body">
          <span class="file-name">{{ file.name }}</span>
          <span v-if="file.artifact" class="file-path">{{ file.artifact }}</span>
          <span v-else-if="file.message" class="result-error">
            {{ file.code }}: {{ file.message }}
          </span>
          <ul v-if="file.warnings.length" class="result-warnings">
            <li v-for="warning in file.warnings" :key="warning.code + warning.message">
              <code>{{ warning.code }}</code>: {{ warning.message }}
            </li>
          </ul>
        </div>
        <div v-if="file.artifact" class="result-actions">
          <button
            type="button"
            class="button button-small"
            @click="openPackage(file)"
          >
            Buka paket
          </button>
          <button
            type="button"
            class="button button-small"
            @click="reveal(file)"
          >
            Tampilkan di Explorer
          </button>
        </div>
      </li>
    </ul>
  </div>
</template>
