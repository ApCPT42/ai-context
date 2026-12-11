import { computed, onBeforeUnmount, ref } from "vue";
import {
  cancelTask,
  describeIpcError,
  startTask,
  type ArtifactRef,
  type FileOutcome,
  type TaskEvent,
  type TaskKind,
  type TaskPhase,
  type TaskRequest,
  type TaskStatus,
} from "../services/ipc";

/** Shared task state for both menus: start, stream, cancel, show result. */
export function useTask(kind: TaskKind) {
  const taskId = ref<string | null>(null);
  const status = ref<TaskStatus | "idle">("idle");
  const phase = ref<TaskPhase | "-">("-");
  const percent = ref<number | null>(null);
  const rows = ref(0);
  const totalRows = ref<number | null>(null);
  const elapsedMs = ref(0);
  const errorText = ref("");
  const artifacts = ref<ArtifactRef[]>([]);
  const files = ref<FileOutcome[]>([]);

  const busy = computed(() => status.value === "running" || status.value === "cancelling");
  const barWidth = computed(() => `${percent.value ?? 0}%`);

  function reset() {
    taskId.value = null;
    status.value = "idle";
    phase.value = "-";
    percent.value = null;
    rows.value = 0;
    totalRows.value = null;
    elapsedMs.value = 0;
    errorText.value = "";
    artifacts.value = [];
    files.value = [];
  }

  function handleEvent(event: TaskEvent) {
    // The first event can arrive before `startTask` resolves.
    if (taskId.value === null) {
      taskId.value = event.task_id;
    }
    if (event.task_id !== taskId.value) {
      return;
    }

    switch (event.event) {
      case "started":
        status.value = "running";
        phase.value = event.phase;
        break;
      case "progress":
        phase.value = event.phase;
        rows.value = event.rows ?? 0;
        totalRows.value = event.total_rows;
        percent.value = event.percent;
        elapsedMs.value = event.elapsed_ms;
        break;
      case "file_finished":
        files.value = [...files.value, event.file];
        break;
      case "completed":
        status.value = "succeeded";
        phase.value = "publish";
        percent.value = 100;
        elapsedMs.value = event.elapsed_ms;
        artifacts.value = event.artifacts;
        break;
      case "cancelled":
        status.value = "cancelled";
        elapsedMs.value = event.elapsed_ms;
        break;
      case "failed":
        status.value = "failed";
        errorText.value = `${event.code}: ${event.message}`;
        break;
    }
  }

  async function start(request: Omit<TaskRequest, "kind">) {
    reset();

    try {
      const snapshot = await startTask({ ...request, kind }, handleEvent);
      // Keep a state that a faster event already moved past "queued".
      if (status.value === "idle") {
        taskId.value = snapshot.task_id;
        status.value = snapshot.status;
      }
    } catch (error) {
      reset();
      errorText.value = describeIpcError(error);
    }
  }

  async function cancel() {
    if (!taskId.value) {
      return;
    }
    errorText.value = "";
    try {
      await cancelTask(taskId.value);
      if (status.value === "running") {
        status.value = "cancelling";
      }
    } catch (error) {
      errorText.value = describeIpcError(error);
    }
  }

  onBeforeUnmount(() => {
    if (busy.value && taskId.value) {
      void cancelTask(taskId.value).catch(() => undefined);
    }
  });

  return {
    taskId,
    status,
    phase,
    percent,
    rows,
    totalRows,
    elapsedMs,
    errorText,
    artifacts,
    files,
    busy,
    barWidth,
    start,
    cancel,
  };
}
