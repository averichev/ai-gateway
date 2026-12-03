<script setup lang="ts">
import { useLayout } from '../layout/composables/layout'

defineProps<{ compactOnMobile?: boolean }>()
const { isDarkTheme } = useLayout()
</script>

<template>
  <picture class="app-logo">
    <source
      v-if="compactOnMobile"
      media="(max-width: 640px)"
      srcset="/brand/ai-gateway-mark.svg"
      width="64"
      height="64"
    />
    <img
      :src="isDarkTheme ? '/brand/ai-gateway-logo-on-dark.svg' : '/brand/ai-gateway-logo.svg'"
      width="336"
      height="64"
      alt="AI Gateway"
    />
  </picture>
</template>
