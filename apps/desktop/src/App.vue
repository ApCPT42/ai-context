<script setup lang="ts">
import { ref } from "vue";
import ConversionView from "./views/ConversionView.vue";
import SqlExportView from "./views/SqlExportView.vue";

type MenuId = "conversion" | "sql";

const menus: { id: MenuId; label: string; hint: string }[] = [
  { id: "conversion", label: "File Conversion 4LLM", hint: "Dokumen menjadi paket konteks AI" },
  { id: "sql", label: "SQL Query Exporter", hint: "Ekspor hasil query ke CSV, Excel, JSON" },
];

const active = ref<MenuId>("conversion");
</script>

<template>
  <div class="app">
    <aside class="sidebar">
      <div class="brand">
        <span class="brand-name">AI Context</span>
        <span class="brand-version">v0.1.0</span>
      </div>
      <nav aria-label="Menu utama">
        <button
          v-for="menu in menus"
          :key="menu.id"
          type="button"
          class="menu"
          :class="{ 'menu-active': active === menu.id }"
          :aria-current="active === menu.id ? 'page' : undefined"
          @click="active = menu.id"
        >
          <span class="menu-label">{{ menu.label }}</span>
          <span class="menu-hint">{{ menu.hint }}</span>
        </button>
      </nav>
      <p class="sidebar-footer">Semua proses berjalan lokal di komputer ini.</p>
    </aside>
    <main class="content">
      <ConversionView v-if="active === 'conversion'" />
      <SqlExportView v-else />
    </main>
  </div>
</template>
