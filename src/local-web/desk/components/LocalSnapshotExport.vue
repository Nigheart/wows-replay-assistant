<script setup lang="ts">
import { computed, ref } from 'vue'

import { drawLocalFigure } from '../domain/localFigureDraw'
import { buildLocalSnapshotFigure } from '../domain/localFigure'
import type { ReplayDataset } from '../domain/types'
import { strings } from '../strings'

const props = defineProps<{
  dataset: ReplayDataset
  tSeconds: number
  layers: Record<string, boolean>
  nameMode: 'ship' | 'player' | 'off'
  terrainUrl?: string
  ownObjectId?: string
}>()

const busy = ref(false)
const error = ref('')

const mapDisplayName = computed(() =>
  props.dataset.metadata.mapDisplayName || props.dataset.metadata.mapName || strings.metadataUnavailable)

function safeName(value: string): string {
  return value.replace(/[^\p{L}\p{N}_-]+/gu, '_').slice(0, 40) || 'map'
}

function timeLabel(seconds: number): string {
  const total = Math.max(0, Math.floor(seconds))
  return `${String(Math.floor(total / 60)).padStart(2, '0')}${String(total % 60).padStart(2, '0')}`
}

/**
 * 保存当前时刻的简化图。
 *
 * 图元只取 `querySnapshot` 当前值与此前航迹（`buildLocalSnapshotFigure` 保证不泄漏
 * 未来数据）；导出文件名不含玩家标识，仅含地图名与时刻。
 */
async function saveFigure(): Promise<void> {
  if (busy.value) return
  busy.value = true
  error.value = ''
  try {
    const figure = buildLocalSnapshotFigure({
      dataset: props.dataset,
      tSeconds: props.tSeconds,
      width: 1600,
      height: 1600,
      layers: {
        tracks: props.layers.tracks === true,
        kills: props.layers.kills === true,
        objectives: props.layers.objectives === true,
        relations: props.layers.relations === true,
        captureZones: props.layers.captureZones === true,
      },
      nameMode: props.nameMode,
      mapDisplayName: mapDisplayName.value,
      terrainAvailable: !!props.terrainUrl,
      ownObjectId: props.ownObjectId,
    })
    const canvas = document.createElement('canvas')
    canvas.width = figure.width
    canvas.height = figure.height
    const context = canvas.getContext('2d')
    if (!context) throw new Error(strings.localOpenFigureFailed)
    await drawLocalFigure(context, figure, { terrainUrl: props.terrainUrl })
    const blob = await new Promise<Blob | null>((resolve) => canvas.toBlob((value) => resolve(value), 'image/png'))
    if (!blob) throw new Error(strings.localOpenFigureFailed)
    const url = URL.createObjectURL(blob)
    const link = document.createElement('a')
    link.href = url
    link.download = `wbr-local-${safeName(mapDisplayName.value)}-${timeLabel(props.tSeconds)}.png`
    link.click()
    URL.revokeObjectURL(url)
  } catch {
    // 画布／编码异常可能是浏览器英文异常，不作为玩家文案输出。
    error.value = strings.localOpenFigureFailed
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <span class="local-figure">
    <button
      class="button button--gold button--small"
      type="button"
      :disabled="busy"
      :title="strings.localOpenFigureNote"
      @click="saveFigure"
    >{{ busy ? strings.localOpenFigureBusy : strings.localOpenSaveFigure }}</button>
    <span v-if="error" class="inline-error inline-error--light" role="alert">{{ error }}</span>
  </span>
</template>

<style scoped>
.local-figure { display: inline-flex; align-items: center; gap: 8px; }
.local-figure .inline-error { margin: 0; }
</style>
