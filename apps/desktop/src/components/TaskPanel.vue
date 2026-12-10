<script setup lang="ts">
import { computed, ref } from "vue";
import { describeIpcError, pickDirectory, type TaskKind } from "../services/ipc";
import { useTask } from "../composables/useTask";

const props = defineProps<{ kind: TaskKind; startLabel: string }>();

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
} = useTask(props.kind);

const statusText = computed(() => {
  switch (status.value) {
    case "running":
      return "Berjalan";
    case "cancelling":
      return "Membatalkan";
    case "succeeded":
      return "Selesai (task palsu)";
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
  await start({ output_dir: outputDir.value.trim(), label: props.kind });
}
</script>

<template>
  <div class="panel">
    <h2>Uji task (task palsu)</h2>
    <p class="panel-note">
      Panel ini menguji IPC dan siklus start/cancel. Belum ada konversi nyata, dan tidak ada file
      yang ditulis. Folder boleh di mana saja, di drive mana pun.
    </p>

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
        :disabled="busy || outputDir.trim() === ''"
        @click="run"
      >
        {{ startLabel }}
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

    <p v-if="status === 'succeeded'" class="status-line">
      Task palsu selesai. Tidak ada file yang ditulis.
    </p>
    <p v-if="errorText" class="error-text">{{ errorText }}</p>

    <ul v-if="artifacts.length" class="artifacts">
      <li v-for="item in artifacts" :key="item.path">{{ item.kind }}: {{ item.path }}</li>
    </ul>
  </div>
</template>
