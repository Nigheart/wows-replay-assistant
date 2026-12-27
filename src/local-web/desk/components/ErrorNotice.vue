<script setup lang="ts">
import type { PresentedError } from '../domain/errorPresentation'
import { strings } from '../strings'

/**
 * D30 TP19.3：玩家错误提示。
 *
 * 只渲染已经过 `presentError` 的安全摘要；技术定位信息（错误码／请求编号／HTTP 状态）
 * 放在默认折叠的「排查详情」里，不作为主提示，也不输出原始后端 message。
 */
defineProps<{
  error: PresentedError | null
  tone?: 'light'
}>()
</script>

<template>
  <div v-if="error" class="inline-error" :class="{ 'inline-error--light': tone === 'light' }" role="alert">
    <span>{{ error.message }}</span>
    <details v-if="error.detail" class="error-detail">
      <summary>{{ strings.errorDetailToggle }}</summary>
      <span>{{ error.detail }}</span>
    </details>
  </div>
</template>

<style scoped>
.error-detail {
  margin-top: 4px;
  font-size: 10px;
  line-height: 1.5;
}

.error-detail summary {
  cursor: pointer;
  opacity: .85;
}

.error-detail > span {
  display: block;
  margin-top: 2px;
  font-family: var(--mono);
  overflow-wrap: anywhere;
}
</style>
