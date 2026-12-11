<script setup lang="ts">
import { computed, ref } from "vue";
import {
  describeIpcError,
  pickDirectory,
  pickFile,
  revealResult,
} from "../services/ipc";
import { useTask } from "../composables/useTask";

const databasePath = ref("");
const sql = ref("");
const format = ref("csv");
const outputDir = ref("");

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
} = useTask("sql_export");

const ready = computed(
  () =>
    databasePath.value.trim() !== "" &&
    sql.value.trim() !== "" &&
    outputDir.value.trim() !== "",
);

const statusText = computed(() => {
  switch (status.value) {
    case "running":
      return "Berjalan";
    case "cancelling":
      return "Membatalkan";
    case "succeeded":
      return "Selesai";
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

async function chooseDatabase() {
  errorText.value = "";
  try {
    const selected = await pickFile("Pilih file database SQLite", ["sqlite", "sqlite3", "db"]);
    if (selected) {
      databasePath.value = selected;
    }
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

async function run() {
  await start({
    output_dir: outputDir.value.trim(),
    database_path: databasePath.value.trim(),
    sql: sql.value,
    format: format.value,
  });
}

async function reveal(path: string) {
  errorText.value = "";
  try {
    await revealResult(path);
  } catch (error) {
    errorText.value = describeIpcError(error);
  }
}
</script>

<template>
  <div class="panel">
    <h2>Ekspor SQLite</h2>
    <p class="panel-note">
      Query berjalan read-only pada file SQLite yang Anda pilih. Hasil ditulis ke folder output
      dengan nama unik, dan file lama tidak ditimpa.
    </p>

    <div class="field">
      <input
        v-model="databasePath"
        class="path-input"
        type="text"
        placeholder="File database SQLite belum dipilih"
        aria-label="File database SQLite"
        :disabled="busy"
      />
      <button type="button" class="button" :disabled="busy" @click="chooseDatabase">
        Pilih file
      </button>
    </div>

    <label class="field-column">
      <span class="field-label">Query</span>
      <textarea
        v-model="sql"
        class="query-input"
        rows="6"
        spellcheck="false"
        placeholder="SELECT ... FROM ..."
        aria-label="Query SQL"
        :disabled="busy"
      ></textarea>
    </label>

    <div class="field">
      <label class="inline-field">
        Format
        <select v-model="format" class="select" :disabled="busy">
          <option value="csv">CSV</option>
          <option value="xlsx">Excel (XLSX)</option>
          <option value="json">JSON</option>
        </select>
      </label>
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
        :disabled="busy || !ready"
        @click="run"
      >
        Mulai ekspor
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
      <span>Baris: {{ rows }}<template v-if="totalRows !== null"> / {{ totalRows }}</template></span>
      <span>Waktu: {{ elapsedMs }} ms</span>
      <span>Task ID: {{ taskId ?? "-" }}</span>
    </p>

    <p v-if="errorText" class="error-text">{{ errorText }}</p>

    <ul v-if="artifacts.length" class="artifacts">
      <li v-for="item in artifacts" :key="item.path" class="artifact-row">
        <span class="artifact-path">File hasil: {{ item.path }}</span>
        <button
          type="button"
          class="button button-small"
          @click="reveal(item.path)"
        >
          Tampilkan di Explorer
        </button>
      </li>
    </ul>
  </div>
</template>
