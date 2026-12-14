<script setup lang="ts">
import { computed, ref, watch } from "vue";
import {
  describeIpcError,
  describePhase,
  pickDirectory,
  pickFile,
  revealResult,
  testSqliteConnection,
  type ConnectionProfile,
  type TaskRequest,
} from "../services/ipc";
import { useTask } from "../composables/useTask";
import ConnectionProfiles from "./ConnectionProfiles.vue";

const source = ref<"sqlite" | "oracle">("sqlite");
const databasePath = ref("");
const oracleProfile = ref<ConnectionProfile | null>(null);
const sql = ref("");
const format = ref("csv");
const outputDir = ref("");
const testingConnection = ref(false);
const testMessage = ref("");
const testError = ref("");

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

const ready = computed(() => {
  if (sql.value.trim() === "" || outputDir.value.trim() === "") {
    return false;
  }
  if (source.value === "oracle") {
    return Boolean(oracleProfile.value?.id && oracleProfile.value.has_password);
  }
  return databasePath.value.trim() !== "";
});

const canTestSqlite = computed(
  () => databasePath.value.trim() !== "" && !busy.value && !testingConnection.value,
);

const sqliteTestHint = computed(() =>
  databasePath.value.trim() === ""
    ? "Pilih file database dulu."
    : "Uji koneksi dan jalankan SELECT 1.",
);

watch(databasePath, () => {
  testMessage.value = "";
  testError.value = "";
});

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

async function testSqlite() {
  if (!canTestSqlite.value) {
    return;
  }
  testingConnection.value = true;
  testMessage.value = "";
  testError.value = "";
  try {
    const result = await testSqliteConnection(databasePath.value.trim());
    testMessage.value = `${result.message} (${result.elapsed_ms} ms)`;
  } catch (error) {
    testError.value = describeIpcError(error);
  } finally {
    testingConnection.value = false;
  }
}

async function run() {
  if (testingConnection.value) {
    return;
  }
  const request: Omit<TaskRequest, "kind"> = {
    output_dir: outputDir.value.trim(),
    sql: sql.value,
    format: format.value,
  };
  if (source.value === "oracle") {
    request.profile_id = oracleProfile.value?.id ?? "";
  } else {
    request.database_path = databasePath.value.trim();
  }
  await start(request);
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
    <h2>Ekspor SQL</h2>
    <p class="panel-note">
      Query berjalan read-only. Hasil ditulis ke folder output dengan nama unik, dan file lama
      tidak ditimpa.
    </p>

    <div class="source-switch">
      <button
        type="button"
        class="button"
        :class="{ 'button-primary': source === 'sqlite' }"
        :disabled="busy || testingConnection"
        @click="source = 'sqlite'"
      >
        SQLite
      </button>
      <button
        type="button"
        class="button"
        :class="{ 'button-primary': source === 'oracle' }"
        :disabled="busy || testingConnection"
        @click="source = 'oracle'"
      >
        Oracle 11.2
      </button>
    </div>

    <div v-if="source === 'sqlite'">
      <div class="field">
        <input
          v-model="databasePath"
          class="path-input"
          type="text"
          placeholder="File database SQLite belum dipilih"
          aria-label="File database SQLite"
          :disabled="busy || testingConnection"
        />
        <button
          type="button"
          class="button"
          :disabled="busy || testingConnection"
          @click="chooseDatabase"
        >
          Pilih file
        </button>
        <button
          type="button"
          class="button"
          :disabled="!canTestSqlite"
          :title="sqliteTestHint"
          @click="testSqlite"
        >
          {{ testingConnection ? "Menguji..." : "Uji koneksi" }}
        </button>
      </div>
      <p v-if="testMessage" class="panel-note profile-info">{{ testMessage }}</p>
      <p v-if="testError" class="error-text">{{ testError }}</p>
    </div>

    <ConnectionProfiles
      v-else
      :disabled="busy"
      @selected="oracleProfile = $event"
    />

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
        :disabled="busy || testingConnection || !ready"
        @click="run"
      >
        Mulai ekspor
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
