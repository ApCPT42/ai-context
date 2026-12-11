<script setup lang="ts">
import { computed, onMounted, reactive, ref } from "vue";
import { confirm as confirmDialog } from "@tauri-apps/plugin-dialog";
import {
  deleteProfile,
  describeIpcError,
  listProfiles,
  pickDirectory,
  saveProfile,
  testConnection,
  type ConnectionProfile,
  type ProfileInput,
} from "../services/ipc";

const props = defineProps<{ disabled: boolean }>();
const emit = defineEmits<{ selected: [profile: ConnectionProfile | null] }>();

const profiles = ref<ConnectionProfile[]>([]);
const selectedId = ref("");
const savedId = ref("");
const form = reactive<ProfileInput>(emptyForm());
const password = ref("");
const loading = ref(false);
const saving = ref(false);
const testing = ref(false);
const errorText = ref("");
const infoText = ref("");
const savedSnapshot = ref("");

function emptyForm(): ProfileInput {
  return {
    id: "",
    name: "Oracle 11.2",
    driver: "oracle",
    host: "",
    port: 1521,
    connect_type: "service_name",
    service_name: "",
    sid: "",
    username: "",
    oracle_client_dir: "",
  };
}

function snapshot(): string {
  return JSON.stringify({
    name: form.name.trim(),
    host: form.host.trim(),
    port: form.port,
    connect_type: form.connect_type,
    service_name: form.service_name.trim(),
    sid: form.sid.trim(),
    username: form.username.trim(),
    oracle_client_dir: form.oracle_client_dir.trim(),
  });
}

const validForm = computed(() => {
  if (!form.name.trim() || !form.host.trim() || !form.username.trim()) {
    return false;
  }
  if (!Number.isInteger(form.port) || form.port < 1 || form.port > 65535) {
    return false;
  }
  if (form.connect_type === "service_name" && !form.service_name.trim()) {
    return false;
  }
  if (form.connect_type === "sid" && !form.sid.trim()) {
    return false;
  }
  return true;
});

const selectedProfile = computed(
  () => profiles.value.find((profile) => profile.id === savedId.value) ?? null,
);
const dirty = computed(() => snapshot() !== savedSnapshot.value || password.value !== "");
const busy = computed(() => loading.value || saving.value || testing.value);
const canSave = computed(() => validForm.value && !busy.value && !props.disabled);
const canTest = computed(
  () =>
    savedId.value !== "" &&
    !dirty.value &&
    Boolean(selectedProfile.value?.has_password) &&
    !busy.value &&
    !props.disabled,
);

const statusLabel = computed(() => {
  if (testing.value) {
    return "Menguji koneksi";
  }
  if (!savedId.value) {
    return "Belum disimpan";
  }
  if (dirty.value) {
    return "Perubahan belum diuji";
  }
  if (selectedProfile.value?.verified && selectedProfile.value.has_password) {
    return "Teruji";
  }
  return "Belum diverifikasi";
});

const badgeClass = computed(() => {
  if (
    savedId.value &&
    !dirty.value &&
    selectedProfile.value?.verified &&
    selectedProfile.value.has_password
  ) {
    return "badge badge-ok";
  }
  if (savedId.value) {
    return "badge badge-warn";
  }
  return "badge badge-muted";
});

const testHint = computed(() => {
  if (!savedId.value) {
    return "Simpan profil dulu sebelum menguji koneksi.";
  }
  if (dirty.value) {
    return "Simpan perubahan dulu sebelum menguji koneksi.";
  }
  if (!selectedProfile.value?.has_password) {
    return "Simpan password Oracle dulu.";
  }
  return "Uji koneksi ke database Oracle.";
});

function formatDate(value: number | null): string {
  if (!value) {
    return "-";
  }
  return new Date(value).toLocaleString("id-ID");
}

function applyProfile(profile: ConnectionProfile) {
  selectedId.value = profile.id;
  savedId.value = profile.id;
  Object.assign(form, {
    id: profile.id,
    name: profile.name,
    driver: "oracle",
    host: profile.host,
    port: profile.port,
    connect_type: profile.connect_type,
    service_name: profile.service_name,
    sid: profile.sid,
    username: profile.username,
    oracle_client_dir: profile.oracle_client_dir,
  });
  password.value = "";
  savedSnapshot.value = snapshot();
  errorText.value = "";
  infoText.value = "";
  emit("selected", profile);
}

function startNew() {
  Object.assign(form, emptyForm());
  selectedId.value = "";
  savedId.value = "";
  password.value = "";
  savedSnapshot.value = "";
  errorText.value = "";
  infoText.value = "Isi data, simpan profil, lalu uji koneksi.";
  emit("selected", null);
}

function onSelect() {
  const profile = profiles.value.find((item) => item.id === selectedId.value);
  if (profile) {
    applyProfile(profile);
  } else {
    startNew();
  }
}

async function reload() {
  profiles.value = await listProfiles();
  if (!savedId.value) {
    return;
  }
  const updated = profiles.value.find((profile) => profile.id === savedId.value);
  if (updated) {
    emit("selected", updated);
  }
}

async function chooseClientDir() {
  errorText.value = "";
  try {
    const selected = await pickDirectory("Pilih folder Oracle Instant Client");
    if (selected) {
      form.oracle_client_dir = selected;
    }
  } catch (error) {
    errorText.value = describeIpcError(error);
  }
}

async function save() {
  if (!canSave.value) {
    return;
  }
  saving.value = true;
  errorText.value = "";
  infoText.value = "";
  try {
    const saved = await saveProfile({ ...form, id: savedId.value }, password.value || null);
    password.value = "";
    await reload();
    applyProfile(saved);
    infoText.value = "Profil disimpan. Uji koneksi untuk menandai teruji.";
  } catch (error) {
    errorText.value = describeIpcError(error);
  } finally {
    saving.value = false;
  }
}

async function test() {
  if (!canTest.value) {
    return;
  }
  testing.value = true;
  errorText.value = "";
  infoText.value = "";
  try {
    const result = await testConnection(savedId.value);
    try {
      await reload();
    } catch {
      // The test itself succeeded; a stale list is not a connection failure.
    }
    infoText.value = `${result.message} (${result.elapsed_ms} ms)`;
  } catch (error) {
    errorText.value = describeIpcError(error);
    try {
      await reload();
    } catch {
      // Keep the connection error visible.
    }
  } finally {
    testing.value = false;
  }
}

async function remove() {
  if (!savedId.value || busy.value || props.disabled) {
    return;
  }
  const confirmed = await confirmDialog(
    `Hapus profil "${form.name}" dan password tersimpan?`,
    { title: "Hapus profil", kind: "warning", okLabel: "Hapus", cancelLabel: "Batal" },
  );
  if (!confirmed) {
    return;
  }
  saving.value = true;
  errorText.value = "";
  infoText.value = "";
  try {
    await deleteProfile(savedId.value);
    await reload();
    startNew();
    infoText.value = "Profil dan password tersimpan sudah dihapus.";
  } catch (error) {
    errorText.value = describeIpcError(error);
  } finally {
    saving.value = false;
  }
}

onMounted(async () => {
  loading.value = true;
  try {
    await reload();
    if (profiles.value.length) {
      applyProfile(profiles.value[0]);
    } else {
      startNew();
    }
  } catch (error) {
    startNew();
    errorText.value = describeIpcError(error);
  } finally {
    loading.value = false;
  }
});
</script>

<template>
  <div class="profile-box">
    <div class="field">
      <label class="inline-field">
        Profil
        <select
          v-model="selectedId"
          class="select profile-select"
          :disabled="busy || props.disabled"
          @change="onSelect"
        >
          <option value="">Profil baru</option>
          <option v-for="profile in profiles" :key="profile.id" :value="profile.id">
            {{ profile.name }}
          </option>
        </select>
      </label>
      <button
        type="button"
        class="button button-small"
        :disabled="busy || props.disabled"
        @click="startNew"
      >
        Profil baru
      </button>
      <span :class="badgeClass">{{ statusLabel }}</span>
    </div>

    <p class="panel-note profile-note">
      Oracle 11.2 memakai Instant Client 19 dan mode Thick. Profil tetap
      <strong>belum diverifikasi</strong> sampai uji koneksi berhasil. Uji koneksi hanya memeriksa
      koneksi, bukan hasil ekspor.
    </p>

    <div class="profile-grid">
      <label class="field-column">
        <span class="field-label">Nama profil</span>
        <input
          v-model="form.name"
          class="path-input"
          type="text"
          maxlength="80"
          placeholder="Contoh: Oracle kantor"
          :disabled="busy || props.disabled"
        />
      </label>

      <label class="field-column">
        <span class="field-label">Host</span>
        <input
          v-model="form.host"
          class="path-input"
          type="text"
          maxlength="255"
          placeholder="192.168.1.10"
          :disabled="busy || props.disabled"
        />
      </label>

      <label class="field-column">
        <span class="field-label">Port</span>
        <input
          v-model.number="form.port"
          class="path-input"
          type="number"
          min="1"
          max="65535"
          :disabled="busy || props.disabled"
        />
      </label>

      <label class="field-column">
        <span class="field-label">Tipe koneksi</span>
        <select v-model="form.connect_type" class="select" :disabled="busy || props.disabled">
          <option value="service_name">Service name</option>
          <option value="sid">SID</option>
        </select>
      </label>

      <label v-if="form.connect_type === 'service_name'" class="field-column">
        <span class="field-label">Service name</span>
        <input
          v-model="form.service_name"
          class="path-input"
          type="text"
          maxlength="256"
          placeholder="ORCL"
          :disabled="busy || props.disabled"
        />
      </label>

      <label v-else class="field-column">
        <span class="field-label">SID</span>
        <input
          v-model="form.sid"
          class="path-input"
          type="text"
          maxlength="256"
          placeholder="ORCL"
          :disabled="busy || props.disabled"
        />
      </label>

      <label class="field-column">
        <span class="field-label">Username</span>
        <input
          v-model="form.username"
          class="path-input"
          type="text"
          maxlength="128"
          autocomplete="username"
          placeholder="USERNAME"
          :disabled="busy || props.disabled"
        />
      </label>

      <label class="field-column">
        <span class="field-label">Password</span>
        <input
          v-model="password"
          class="path-input"
          type="password"
          maxlength="1024"
          autocomplete="new-password"
          :placeholder="
            selectedProfile?.has_password
              ? 'Password tersimpan. Isi hanya untuk mengganti.'
              : 'Password Oracle'
          "
          :disabled="busy || props.disabled"
        />
      </label>

      <div class="field-column profile-wide">
        <span class="field-label">Folder Oracle Instant Client (opsional, perlu untuk 11.2)</span>
        <div class="field">
          <input
            v-model="form.oracle_client_dir"
            class="path-input"
            type="text"
            placeholder="C:\\oracle\\instantclient_19_xx"
            :disabled="busy || props.disabled"
          />
          <button
            type="button"
            class="button"
            :disabled="busy || props.disabled"
            @click="chooseClientDir"
          >
            Pilih folder
          </button>
        </div>
      </div>
    </div>

    <div class="profile-actions">
      <button type="button" class="button button-primary" :disabled="!canSave" @click="save">
        {{ saving ? "Menyimpan..." : "Simpan profil" }}
      </button>
      <button
        type="button"
        class="button"
        :disabled="!canTest"
        :title="testHint"
        @click="test"
      >
        {{ testing ? "Menguji..." : "Uji koneksi" }}
      </button>
      <button
        type="button"
        class="button"
        :disabled="!savedId || busy || props.disabled"
        @click="remove"
      >
        Hapus profil
      </button>
      <span v-if="selectedProfile?.last_tested_at" class="meta profile-tested">
        Terakhir diuji: {{ formatDate(selectedProfile.last_tested_at) }}
      </span>
    </div>

    <p v-if="loading" class="panel-note">Memuat profil...</p>
    <p v-if="infoText" class="panel-note profile-info">{{ infoText }}</p>
    <p v-if="errorText" class="error-text">{{ errorText }}</p>
  </div>
</template>
