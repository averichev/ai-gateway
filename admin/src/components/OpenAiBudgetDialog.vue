<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import Button from 'primevue/button'
import Dialog from 'primevue/dialog'
import InputText from 'primevue/inputtext'
import Message from 'primevue/message'
import Password from 'primevue/password'
import { fetchBudgetProject, formatApiError, saveBudgetProject, type TenantItem } from '../api'

const props = defineProps<{ tenant: TenantItem }>()
const emit = defineEmits<{ close: [] }>()
const savedProject = ref<string | null>(null)
const project = ref('')
const adminKey = ref('')
const loaded = ref(false)
const saving = ref(false)
const error = ref('')
const canSave = computed(() => loaded.value && !saving.value && (
  savedProject.value
    ? project.value.trim() !== savedProject.value || Boolean(adminKey.value.trim())
    : Boolean(project.value.trim() && adminKey.value.trim())
))

onMounted(async () => {
  try {
    savedProject.value = await fetchBudgetProject(props.tenant.id)
    project.value = savedProject.value ?? ''
    loaded.value = true
  } catch (cause) {
    error.value = formatApiError(cause, 'Не удалось прочитать привязку проекта')
  }
})

async function save() {
  if (!canSave.value) return
  saving.value = true
  error.value = ''
  try {
    await saveBudgetProject(props.tenant.id, project.value.trim() || null, adminKey.value.trim() || undefined)
    adminKey.value = ''
    emit('close')
  } catch (cause) {
    error.value = formatApiError(cause, 'Не удалось сохранить привязку проекта')
  } finally {
    saving.value = false
  }
}
</script>

<template>
  <Dialog :visible="true" modal :closable="!saving" :close-on-escape="!saving" class="admin-dialog"
    :header="`Бюджет OpenAI · ${tenant.name}`" @update:visible="emit('close')">
    <form class="admin-form" @submit.prevent="save">
      <p>Фактум показывает остаток месячного бюджета этого проекта. Лимит задаётся в панели OpenAI.</p>
      <Message v-if="error" severity="error" :closable="false">{{ error }}</Message>
      <div class="field">
        <label for="budgetProject">ID проекта OpenAI</label>
        <InputText id="budgetProject" v-model="project" placeholder="proj_…" :disabled="!loaded || saving" />
        <small v-if="savedProject">Чтобы отключить индикатор, очистите ID проекта и сохраните изменения.</small>
      </div>
      <div class="field">
        <label for="budgetAdminKey">OpenAI Admin API key</label>
        <Password input-id="budgetAdminKey" v-model="adminKey" :feedback="false" fluid
          autocomplete="new-password" :disabled="!loaded || saving || !project.trim()"
          :placeholder="savedProject ? 'Введите для замены сохранённого ключа' : ''" />
      </div>
      <div class="flex justify-end gap-3">
        <Button type="button" label="Отмена" text severity="secondary" :disabled="saving" @click="emit('close')" />
        <Button type="submit" :label="savedProject && !project.trim() ? 'Отключить' : 'Сохранить'" :disabled="!canSave" :loading="saving" />
      </div>
    </form>
  </Dialog>
</template>
