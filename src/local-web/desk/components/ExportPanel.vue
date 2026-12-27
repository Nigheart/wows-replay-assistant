<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from 'vue'
import { api, ApiClientError, LAYOUT_LAYERS } from '../api/client'
import type { ExportLayer, ExportRequest } from '../api/client'
import type { ExportResponse } from '../api/types'
import type { ReplayDataset } from '../domain/types'
import { exportEventSummary, exportObjectSummary, exportStateLabel, formatLocalDate } from '../api/view'
import { presentDiagnostic, presentError, type PresentedError } from '../domain/errorPresentation'
import { strings } from '../strings'
import ErrorNotice from './ErrorNotice.vue'

const props = defineProps<{
  replayId: string
  dataset: ReplayDataset
  tSeconds: number
  focusIds: string[]
  /** D20.M3：与地图、本舰面板共用的图标来源；默认官方。 */
  iconSource?: 'official' | 'vector'
}>()

type ExportLayerOption = { key: string; layer: ExportLayer; label: string; availability: string; supported: boolean }

/** 与服务端渲染器已实现的几何图层保持一致。 */
const RENDERER_GEOMETRY_LAYERS: ReadonlySet<ExportLayer> = new Set<ExportLayer>([
  'tracks', 'ships', 'events', 'scores', 'smoke', 'radar', 'visibility',
  'capture_zones', 'consumables', 'shell_salvos', 'torpedoes', 'planes',
  'relations', 'engagement', 'grid', 'scale', 'legend', 'roster', 'event_table', 'settlement',
])

const exportType = ref<'overview' | 'snapshot'>('overview')
const format = ref<'svg' | 'png'>('png')
const labels = ref({ ship_names: true, player_names: true })
const selectedLayers = ref<Record<string, boolean>>({ tracks: true, ships: true, events: true, scores: true, smoke: false, radar: false, visibility: false, capture_zones: false, consumables: false, shell_salvos: false, torpedoes: false, planes: false })
const includeCombat = ref(false)
/** 击沉关系箭头独立开关：不随「含交战层」联动，默认保持可见。 */
const includeRelations = ref(true)
/** 交战窗口秒数；服务端只接受 60／120。 */
const engagementWindow = ref<number>(60)
const busy = ref(false)
const exportStatus = ref<ExportResponse | null>(null)
/**
 * D30 TP19 R1：计数句。
 *
 * `key_events`／`objects_observed` 缺失时给「未记录」，不再用 0 或破折号冒充；
 * 计数确实为 0 时仍显示 0。没有 `events_total`／`objects_total` 就整句不显示。
 */
const eventSummaryText = computed(() => exportEventSummary(exportStatus.value?.counts))
const objectSummaryText = computed(() => exportObjectSummary(exportStatus.value?.counts))
const exportError = ref<PresentedError | null>(null)
/** D30 TP22.3：导出诊断按稳定 code 给出图语境摘要，原始正文只进折叠详情。 */
const exportDiagnostic = computed(() => presentDiagnostic(exportStatus.value?.diagnostic, 'export'))
const exportId = ref<string | null>(null)
const downloadBusy = ref(false)
let pollTimer = 0

const layerItems = computed((): ExportLayerOption[] => {
  const option = (key: string, layer: ExportLayer, label: string, availability: string): ExportLayerOption => ({
    key,
    layer,
    label,
    availability,
    // 门控由「渲染器几何是否已实现」决定，而不是按图层名写死。
    supported: RENDERER_GEOMETRY_LAYERS.has(layer),
  })
  return [
    option('tracks', 'tracks', strings.layerTracks, 'available'),
    option('ships', 'ships', strings.layerShips, 'available'),
    option('events', 'events', strings.layerEvents, 'available'),
    option('scores', 'scores', strings.layerScores, 'available'),
    option('smoke', 'smoke', strings.layerSmoke, props.dataset.smokeCapability.availability),
    option('radar', 'radar', strings.layerRadar, props.dataset.radarCapability.availability),
    option('visibility', 'visibility', strings.layerDetection, props.dataset.visibilityCapability.availability),
    option('capture_zones', 'capture_zones', strings.layerCaptureZones, props.dataset.captureZonesCapability.availability),
    option('consumables', 'consumables', strings.layerConsumables, props.dataset.consumablesCapability.availability),
    option('shell_salvos', 'shell_salvos', strings.layerShellSalvos, props.dataset.shellSalvosCapability.availability),
    option('torpedoes', 'torpedoes', strings.layerTorpedoes, props.dataset.torpedoesCapability.availability),
    option('planes', 'planes', strings.layerPlanes, props.dataset.planesCapability.availability),
  ]
})

/**
 * 组装交给服务端的图层清单。
 *
 * 渲染器把 `layers` 当**替换**清单：版面层（名单／图例／附表／网格／比例尺）必须显式带上，
 * 否则用户一勾选图层，整张图的名单与附表就消失。交战层同理由本函数按开关补齐。
 */
function buildLayers(): ExportLayer[] {
  const layers = new Set<ExportLayer>(LAYOUT_LAYERS)
  for (const item of layerItems.value) {
    if (!item.supported) continue
    if (['unknown', 'unavailable'].includes(item.availability)) continue
    if (!selectedLayers.value[item.key]) continue
    layers.add(item.layer)
  }
  if (includeCombat.value) layers.add('engagement')
  if (includeRelations.value) layers.add('relations')
  // 整局图补结算区；时刻图带 settlement 会被服务端直接拒绝。
  if (exportType.value === 'overview') layers.add('settlement')
  return [...layers]
}
const expectedFileUrl = computed(() => exportId.value ? `/api/exports/${encodeURIComponent(exportId.value)}/file` : '')
const canDownload = computed(() => exportStatus.value?.state === 'ready'
  && exportStatus.value.file_url === expectedFileUrl.value
  && !!expectedFileUrl.value)

/**
 * D20.E1：ready 后预览最终导出文件。
 *
 * 预览直接用与下载相同的 `file_url`，因此看到的就是最终成品；预览失败只提示、不阻塞下载，
 * 也不要求用户再确认一次。每次新请求或回放切换都会重置预览状态并释放上一轮的 blob。
 */
const previewUrl = ref('')
const previewFailed = ref(false)
const previewZoomed = ref(false)
let previewObjectUrl = ''

function releasePreview(): void {
  if (previewObjectUrl) {
    URL.revokeObjectURL(previewObjectUrl)
    previewObjectUrl = ''
  }
  previewUrl.value = ''
  previewFailed.value = false
  previewZoomed.value = false
}

function preparePreview(): void {
  releasePreview()
  if (!canDownload.value) return
  // 用同一 file_url 取回字节再生成同源 blob，避免依赖浏览器对 img 的凭据／缓存策略，
  // 也保证预览内容与下载字节完全一致。
  void api.downloadExport(exportId.value!).then((blob) => {
    previewObjectUrl = URL.createObjectURL(blob)
    previewUrl.value = previewObjectUrl
  }).catch(() => { previewFailed.value = true })
}

function errorMessage(error: unknown): PresentedError {
  // 出图服务未启用（501／export_unavailable）用专门说明，不再说"服务器出错了"。
  if (error instanceof ApiClientError && (error.status === 501 || error.body?.error_code === 'export_unavailable')) {
    return { message: strings.exportUnavailable }
  }
  return presentError(error, 'export')
}

/** 快照范围里的时刻文本：与面板其他时间显示一致（分:秒）。 */
const snapshotTimeText = computed(() => `${Math.floor(props.tSeconds / 60).toString().padStart(2, '0')}:${Math.floor(props.tSeconds % 60).toString().padStart(2, '0')}`)

async function generate() {
  if (busy.value) return
  busy.value = true
  exportError.value = null
  exportStatus.value = null
  exportId.value = null
  releasePreview()
  window.clearTimeout(pollTimer)
  const layers = buildLayers()
  const request: ExportRequest = {
    type: exportType.value,
    ...(exportType.value === 'snapshot' ? { t_s: props.tSeconds } : {}),
    layers,
    label_settings: { ...labels.value },
    focus_ids: [...props.focusIds],
    theme: 'default',
    format: format.value,
    size: { width: 3840, height: 2160 },
    combat_preset: includeCombat.value ? 'with_combat' : 'without_combat',
    ...(includeCombat.value ? { engagement_window_s: engagementWindow.value } : {}),
    // 与地图、本舰面板同一状态透传（export 合同 §1.1）。
    icon_source: props.iconSource ?? 'official',
  }
  try {
    const created = await api.createExport(props.replayId, request)
    exportId.value = created.export_id
    await pollExport(created.export_id)
  } catch (error) {
    exportError.value = errorMessage(error)
  } finally {
    busy.value = false
  }
}

async function pollExport(id: string) {
  try {
    const status = await api.getExport(id)
    exportStatus.value = status
    if (['queued', 'running'].includes(status.state)) {
      pollTimer = window.setTimeout(() => void pollExport(id), 1800)
    } else if (status.state === 'ready') {
      preparePreview()
    }
  } catch (error) {
    exportError.value = errorMessage(error)
  }
}

async function download() {
  if (!exportId.value || !canDownload.value || downloadBusy.value) return
  downloadBusy.value = true
  exportError.value = null
  try {
    const blob = await api.downloadExport(exportId.value)
    const url = URL.createObjectURL(blob)
    const anchor = document.createElement('a')
    anchor.href = url
    anchor.download = `wbr-${exportType.value}-${new Date().toISOString().replace(/[:.]/g, '-')}.${format.value}`
    anchor.click()
    window.setTimeout(() => URL.revokeObjectURL(url), 1000)
  } catch (error) {
    exportError.value = errorMessage(error)
  } finally {
    downloadBusy.value = false
  }
}

watch(() => props.replayId, () => {
  exportStatus.value = null
  exportId.value = null
  exportError.value = null
  window.clearTimeout(pollTimer)
  releasePreview()
})
onUnmounted(() => {
  window.clearTimeout(pollTimer)
  releasePreview()
})
</script>

<template>
  <section class="export-panel">
    <div class="export-panel__intro">
      <p class="section-kicker">{{ strings.exportTitle }}</p>
      <p>{{ strings.exportCombatDescription }}</p>
    </div>
    <fieldset class="export-choice">
      <legend>{{ strings.exportType }}</legend>
      <label><input v-model="exportType" type="radio" value="overview" />{{ strings.exportOverview }}<small>{{ strings.exportRangeOverview }}</small></label>
      <label><input v-model="exportType" type="radio" value="snapshot" />{{ strings.exportSnapshot }}<small>{{ strings.exportRangeSnapshot.replace('{time}', snapshotTimeText) }}</small></label>
    </fieldset>
    <div class="export-options">
      <label><span>{{ strings.exportFormat }}</span><select v-model="format"><option value="png">{{ strings.exportPng }}</option><option value="svg">{{ strings.exportSvg }}</option></select></label>
    </div>
    <fieldset class="export-toggles">
      <legend>{{ strings.layers }}</legend>
      <label v-for="item in layerItems" :key="item.key" :class="{ 'export-toggle--unavailable': !item.supported || ['unknown', 'unavailable'].includes(item.availability) }">
        <input v-model="selectedLayers[item.key]" type="checkbox" :disabled="!item.supported || ['unknown', 'unavailable'].includes(item.availability)" />
        <span>{{ item.label }}</span>
        <small v-if="!item.supported">{{ strings.layerCapabilityUnsupported }}</small>
        <small v-else-if="item.availability === 'unavailable'">{{ strings.layerUnavailable }}</small>
        <small v-else-if="item.availability === 'unknown'">{{ strings.layerStateUnknown }}</small>
      </label>
    </fieldset>
    <div class="export-labels">
      <label><input v-model="labels.ship_names" type="checkbox" />{{ strings.showShipNames }}</label>
      <label><input v-model="labels.player_names" type="checkbox" />{{ strings.showPlayerNames }}</label>
    </div>
    <fieldset class="export-feature-control">
      <legend>{{ strings.layerRelations }}</legend>
      <label class="export-combat-toggle"><input v-model="includeRelations" type="checkbox" />{{ strings.exportWithRelations }}</label>
      <small>{{ strings.exportRelationsDescription }}</small>
    </fieldset>
    <fieldset class="export-feature-control">
      <legend>{{ strings.layerEngagement }}</legend>
      <label class="export-combat-toggle"><input v-model="includeCombat" type="checkbox" />{{ strings.exportWithCombat }}</label>
      <template v-if="includeCombat">
        <label class="export-window-control">
          <span>{{ strings.exportEngagementWindow }}</span>
          <select v-model.number="engagementWindow">
            <option :value="60">{{ strings.exportEngagementWindow60 }}</option>
            <option :value="120">{{ strings.exportEngagementWindow120 }}</option>
          </select>
        </label>
        <small>{{ strings.exportEngagementDescription }}</small>
      </template>
    </fieldset>
    <p class="export-selection">{{ focusIds.length ? strings.selectedCount.replace('{count}', String(focusIds.length)) : strings.exportSelectionNone }}</p>
    <p v-if="includeCombat" class="export-focus-hint">{{ strings.exportFocusHint.replace('{seconds}', String(engagementWindow)) }}</p>
    <div class="export-actions">
      <button class="button button--gold button--small" type="button" :disabled="busy" @click="generate">{{ busy ? strings.exportPreparing : strings.exportCreate }}</button>
      <button v-if="canDownload" class="button button--outline button--small" type="button" :disabled="downloadBusy" @click="download">{{ downloadBusy ? strings.loading : strings.downloadImage }}</button>
    </div>
    <div v-if="exportStatus" class="export-status" role="status">
      <b>{{ exportStateLabel(exportStatus.state) }}</b>
      <p v-if="exportDiagnostic">{{ exportDiagnostic.message }}</p>
      <p v-else-if="exportStatus.state === 'ready'">{{ strings.exportSuccess }}</p>
      <p v-else-if="!['queued', 'running'].includes(exportStatus.state)">{{ strings.exportFailed }}</p>
      <details v-if="exportDiagnostic?.detail" class="diagnostic-detail">
        <summary>{{ strings.errorDetailToggle }}</summary>
        <span>{{ exportDiagnostic.detail }}</span>
      </details>
      <p v-if="exportStatus.size">{{ strings.exportDimensions }}：{{ exportStatus.size.width }} × {{ exportStatus.size.height }}</p>
      <p v-if="exportStatus.bytes !== undefined">{{ strings.exportFileSize }}：{{ new Intl.NumberFormat('zh-CN').format(exportStatus.bytes) }} B</p>
      <p v-if="eventSummaryText">{{ eventSummaryText }}</p>
      <p v-if="objectSummaryText">{{ objectSummaryText }}</p>
      <p v-if="exportStatus.expires_at">{{ strings.expiresAt }}：{{ formatLocalDate(exportStatus.expires_at) }}</p>
    </div>
    <ErrorNotice :error="exportError" />
    <!-- D20.E1：预览最终文件（与下载同一 file_url）；可点击放大，失败只提示、不阻塞下载。 -->
    <section v-if="canDownload" class="export-preview" :aria-label="strings.exportPreview">
      <div class="export-preview__head">
        <b>{{ strings.exportPreview }}</b>
      </div>
      <button v-if="previewUrl" class="export-preview__frame" type="button" :title="strings.exportPreviewOpen" @click="previewZoomed = true">
        <img :src="previewUrl" :alt="strings.exportPreview" @error="previewFailed = true" />
      </button>
      <p v-else-if="previewFailed" class="export-preview__failed" role="status">{{ strings.exportPreviewFailed }}</p>
      <p v-else class="export-preview__pending">{{ strings.loading }}</p>
    </section>
    <p v-if="!exportStatus && !exportError" class="export-empty">{{ strings.noExportYet }}</p>

    <div v-if="previewZoomed && previewUrl" class="export-preview-zoom" role="dialog" aria-modal="true" :aria-label="strings.exportPreview" @click.self="previewZoomed = false">
      <button class="export-preview-zoom__close" type="button" :aria-label="strings.exportPreviewClose" :title="strings.exportPreviewClose" @click="previewZoomed = false">×</button>
      <img :src="previewUrl" :alt="strings.exportPreview" />
    </div>
  </section>
</template>
