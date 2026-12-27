<script setup lang="ts">
import { computed } from 'vue'
import markUrl from '../assets/branding/wbr-mark.svg'
import compactUrl from '../assets/branding/wbr-mark-compact.svg'

/**
 * D32／TP21.1：统一品牌图形入口。
 *
 * 只负责图形本身：图标是装饰性的（`aria-hidden`），语义文字由相邻的 WBR／产品名承担。
 * 因此图形加载失败时页面仍保留可读文字，符合降级要求。16／24 px 自动切到减细节版。
 * 尺寸只接受 16—44 px；其余值夹取，避免误用撑开播放台或管理台布局。
 */
const props = defineProps<{ size?: number }>()

const resolved = computed(() => {
  const raw = props.size ?? 32
  const clamped = Math.min(44, Math.max(16, Math.round(raw)))
  return { px: clamped, source: clamped <= 24 ? compactUrl : markUrl }
})
</script>

<template>
  <span class="brand-sigil" :style="{ width: `${resolved.px}px`, height: `${resolved.px}px` }" aria-hidden="true">
    <img :src="resolved.source" alt="" width="32" height="32" decoding="async" />
  </span>
</template>

<style scoped>
.brand-sigil {
  display: inline-flex;
  flex: 0 0 auto;
  align-items: center;
  justify-content: center;
  line-height: 0;
}

.brand-sigil img {
  display: block;
  width: 100%;
  height: 100%;
}
</style>
