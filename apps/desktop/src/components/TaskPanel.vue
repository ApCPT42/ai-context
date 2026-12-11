<script setup lang="ts">
import { computed, ref } from "vue";
import { describeIpcError, pickDirectory, pickFiles } from "../services/ipc";
import { useTask } from "../composables/useTask";

const SUPPORTED_EXTENSIONS = ["txt", "md", "markdown", "csv", "json", "xml", "xlsx"];

const outputDir = ref("");
const sources = ref<string[]>([]);
const {
  taskId,
  status,
  phase,
  percent,
  rows,
  totalRows,
  elapsedMs,
  errorText,
  artifacts,
  busy,
  barWidth,
  start,
  cancel,
} = useTask("conversion");

const ready = computed(
  () => !busy.value && outputDir.value.trim() !== "" && sources.value.length > 0,
);

const partialCount = computed(
  () => artifacts.value.filter((item) => item.kind === "package_partial").length,
);

const statusText = computed(() => {
  switch (status.value) {
    case "running":
      return "Berjalan";
    case "cancelling":
      return "Membatalkan";
    case "succeeded":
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

const succeededText = computed(() =>
  partialCount.value === 0
    ? "Selesai. Semua paket sudah ditulis ke folder output."
    : `Selesai dengan peringatan. ${partialCount.value} paket berstatus partial. Periksa README.md di paket itu.`,
);

function baseName(path: string): string {
  const parts = path.split(/[\\/]/);
  return parts[parts.length - 1] || path;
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
  try {
    const selected = await pickFiles("Pilih file untuk dikonversi", SUPPORTED_EXTENSIONS);
    for (const path of selected) {
      if (!sources.value.includes(path)) {
        sources.value.push(path);
      }
    }
  } catch (error) {
    errorText.value = describeIpcError(error);
  }
}

function removeSource(path: string) {
  sources.value = sources.value.filter((item) => item !== path);
}

async function run() {
  await start({
    output_dir: outputDir.value.trim(),
    sources: [...sources.value],
    label: "conversion",
  });
}
</script>

<template>
  <div class="panel">
    <h2>Konversi file</h2>
    <p class="panel-note">
      Pilih file TXT, Markdown, CSV, JSON, XML, atau XLSX. Setiap file menjadi satu paket di folder
      output. File sumber tidak diubah, dan paket lama tidak ditimpa.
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

    <p class="status-line">Status: <strong>{{ statusText }}</strong> · fase: {{ phase }}</p>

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
      :class="{ 'warning-text': partialCount > 0 }"
    >
      {{ succeededText }}
    </p>
    <p v-if="errorText" class="error-text">{{ errorText }}</p>

    <ul v-if="artifacts.length" class="artifacts">
      <li v-for="item in artifacts" :key="item.path">
        {{ item.kind === "package_partial" ? "Paket partial" : "Paket" }}:
        <code>{{ item.path }}</code>
      </li>
    </ul>
  </div>
</template>
