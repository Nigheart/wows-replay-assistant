<script setup lang="ts">
import { computed, onMounted, onUnmounted, provide, ref, shallowRef, watch } from 'vue'
import { api } from '../api/client'
import { getGuestChunk } from '../api/guestClient'
import { presentSettlementResultValue, presentSettlementTeamResult, settlementAvailabilityAllowsResult } from '../domain/settlementText'
import { loadReplayDataset, DatasetContractError } from '../domain/adapter'
import { ASSET_RESOLVER_KEY } from '../domain/assets/resolver'
import type { DeskSession } from '../domain/deskSession'
import { formatReplayTime, querySnapshot } from '../domain/history'
import { burningSectionCount, hasTrustedScoreTarget, hpPercent, orderShipsByClass, replaySpeedKnots, scoreProgressPercent } from '../domain/deskPresentation'
import { liveRibbonAssetKey, refreshOfficialAssetsAvailability } from '../domain/localAssets'
import type { BattleEvent, DataAvailability, ReplayDataset } from '../domain/types'
import { playbackTimeFromRangeValue, playbackTimeRangeMaximum, playbackTimeRangeStepSeconds, usePlayback, playbackRates, type PlaybackRate } from '../domain/usePlayback'
import { presentConsumableKind, presentGameMode, presentGameType, presentLiveRibbonLabel, presentMatchGroup, presentShipClass, strings } from '../strings'
import { presentError, type PresentedError } from '../domain/errorPresentation'
import { publicSampleDescription } from '../domain/sample/publicSample'
// 本组件另有表示「本舰条目」的 `ownEntry` 计算属性，这里用别名避免遮蔽。
import { ownEntry as dictionaryEntry } from '../ownEntry'
import ErrorNotice from '../components/ErrorNotice.vue'
import TacticalMap from '../components/TacticalMap.vue'
import RosterPanel from '../components/RosterPanel.vue'
import EventPanel from '../components/EventPanel.vue'
import ExportPanel from '../components/ExportPanel.vue'
import LocalSnapshotExport from '../components/LocalSnapshotExport.vue'
import StateHistory from '../components/StateHistory.vue'
import SettlementCard from '../components/SettlementCard.vue'
import IconGlyph from '../components/IconGlyph.vue'
import StatusStateIcon from '../components/StatusStateIcon.vue'
import OwnHullGauge from '../components/OwnHullGauge.vue'
import BrandMark from '../components/BrandMark.vue'
import ReplayArrival from '../components/ReplayEntrance.vue'

const props = defineProps<{ desk: DeskSession }>()
const emit = defineEmits<{ back: [] }>()

/**
 * 资源解析上下文按播放台实例注入（官方／导入私有／本地 object URL）。
 *
 * - v1 本地旧包：图标、舰影与底图来自包内 object URL，不发起任何网络请求；
 * - v2 本地纯数据包：包内无图片，按只读资源 GET 读取网站官方资源，缺资源回退自绘；
 * - 服务器 v2 导入回放：使用网站官方资源，不请求导入私有资源路由。
 */
provide(ASSET_RESOLVER_KEY, props.desk.resolver)
const fromToday = new URLSearchParams(window.location.search).get('from') === 'today'
const isLocal = computed(() => props.desk.kind === 'local')
const isSample = computed(() => props.desk.kind === 'sample')
const isGuest = computed(() => props.desk.kind === 'server' && !!props.desk.guestAnalysisId)

const dataset = shallowRef<ReplayDataset | null>(null)
type ChatChannel = 'global' | 'team' | 'division' | 'unknown'
interface ChatMessage { t_s: number; sender: string; channel: ChatChannel; text: string }
const chatLabels: Record<ChatChannel, string> = {
  global: strings.replayChatGlobal,
  team: strings.replayChatTeam,
  division: strings.replayChatDivision,
  unknown: strings.replayChatOther,
}
const chatMessages = shallowRef<ChatMessage[]>()
const showChat = ref(false)
const visibleChat = computed(() => showChat.value
  ? (chatMessages.value ?? []).filter((message) => message.t_s <= currentTime.value).reverse()
  : [])

async function loadChat(desk: Extract<DeskSession, { kind: 'server' }>, generation: number) {
  try {
    const value = desk.guestAnalysisId
      ? await getGuestChunk<{ chat_messages?: unknown }>(desk.replayId, 'private-chat', desk.guestAnalysisId)
      : await api.getChunk<{ chat_messages?: unknown }>(desk.replayId, 'private-chat')
    if (generation !== loadGeneration || !Array.isArray(value?.chat_messages)) return
    chatMessages.value = value.chat_messages.filter((message): message is ChatMessage =>
      message && Number.isFinite(message.t_s) && typeof message.sender === 'string'
      && typeof message.text === 'string' && Object.hasOwn(chatLabels, message.channel))
  } catch {
    // 旧回放没有聊天文件，读取失败时仍可播放。
  }
}
const loading = ref(true)
const arrivalVisible = ref(props.desk.kind === 'server' || props.desk.kind === 'sample')
const mapReady = ref(false)
const arrivalShip = ref<{ name?: string; assetKey?: string }>({})
const arrivalSilhouette = computed(() => props.desk.resolver.resolve('silhouette', arrivalShip.value.assetKey)?.src)
let loadGeneration = 0
const loadError = ref<PresentedError | null>(null)
const chunkProgress = ref({ loadedChunks: 0, totalChunks: 0, chunkId: '' })
const playback = usePlayback(0, 0)
const playbackState = playback.state
const mapNameMode = ref<'ship' | 'player' | 'off'>('ship')
const mapExpanded = ref(false)
const mapExpandTrigger = ref<HTMLButtonElement | null>(null)
const shipNames = computed(() => mapNameMode.value === 'ship')
const playerNames = computed(() => mapNameMode.value === 'player')
const showExport = ref(false)
/** D20.M3：地图消耗品、本舰面板与导出共用的单一图标来源状态，默认官方。 */
const iconSource = ref<'official' | 'vector'>('official')
const mobilePane = ref<'roster' | 'map' | 'events'>('map')
const layers = ref<Record<string, boolean>>({ tracks: true, kills: true, objectives: true, relations: false, smoke: true, radar: false, detection: true, captureZones: false, consumables: false, shellSalvos: false, torpedoes: false, planes: false })
const selectedInfo = computed(() => {
  const selectedId = playback.state.value.selectedObjectIds[0]
  return selectedId ? dataset.value?.roster.find((entry) => entry.objectId === selectedId) ?? null : null
})
const ownEntry = computed(() => dataset.value?.roster.find((entry) => entry.isOwnShip) ?? null)
const ownSilhouetteAssetKey = computed(() => ownEntry.value?.shipAssetKey)
const ownSilhouetteSrc = computed(() => props.desk.resolver.resolve('silhouette', ownSilhouetteAssetKey.value)?.src)
/** 本地会话（TP11）；服务器会话为 null。 */
const deskLocal = computed(() => props.desk.kind === 'local' ? props.desk : null)
/** 服务器会话的 replayId；本地会话为空串（不渲染服务器导出面板）。 */
const deskServerId = computed(() => props.desk.kind === 'server' ? props.desk.replayId : '')
/** 时刻简图用的底图 URL：与地图同一资源上下文（v1 本地为包内 object URL，v2 为网站资源）。 */
const localTerrainUrl = computed(() => {
  const loaded = dataset.value
  return isLocal.value && loaded ? props.desk.resolver.resolveTerrain(loaded.metadata.mapName) : undefined
})
const snapshot = computed(() => dataset.value ? querySnapshot(dataset.value, playback.state.value.tSeconds, { layers: layers.value, ownObjectId: ownEntry.value?.objectId }) : null)
const currentTime = computed(() => snapshot.value?.tSeconds ?? 0)
const timeSliderMaximum = computed(() => playbackTimeRangeMaximum(dataset.value?.timing.recordedEndSeconds ?? 0))
const timeSliderValue = computed(() => {
  const recordedEnd = dataset.value?.timing.recordedEndSeconds
  return recordedEnd !== undefined && currentTime.value >= recordedEnd ? timeSliderMaximum.value : currentTime.value
})
const ownSnapshot = computed(() => ownEntry.value ? snapshot.value?.ships.find((ship) => ship.objectId === ownEntry.value?.objectId) : undefined)
const shipSnapshotById = computed(() => new Map(snapshot.value?.ships.map((ship) => [ship.objectId, ship]) ?? []))
const selectedSnapshot = computed(() => selectedInfo.value ? shipSnapshotById.value.get(selectedInfo.value.objectId) : undefined)
const ownSpeedKnots = computed(() => {
  const ship = ownSnapshot.value
  if (!ship) return undefined
  if (ship.position.state === 'dead') return 0
  return replaySpeedKnots(ship.speedRaw?.value) ?? (currentTime.value <= 0 ? 0 : undefined)
})
const ownBurning = computed(() => {
  const flags = ownSnapshot.value?.burningFlags
  const initial = currentTime.value <= 0 || ownSnapshot.value?.position.state === 'dead'
  return {
    fire: flags ? burningSectionCount(flags.fireSections) : initial ? 0 : undefined,
    flood: flags ? burningSectionCount(flags.floodSections) : initial ? 0 : undefined,
  }
})
const ownActiveConsumables = computed(() => snapshot.value?.activeConsumables.filter((item) => item.objectId === ownEntry.value?.objectId) ?? [])
const ownActiveConsumableGroups = computed(() => {
  const groups = new Map<string, number>()
  for (const item of ownActiveConsumables.value) groups.set(item.kind, (groups.get(item.kind) ?? 0) + 1)
  return [...groups].map(([kind, count]) => ({ kind, count }))
})
const ownHpPercent = computed(() => hpPercent(ownSnapshot.value?.hp?.value, ownSnapshot.value?.maxHp?.value))
const isSmallRibbon = (key:string) => liveRibbonAssetKey(key).endsWith('::subribbon')
const ownLiveRibbonCounts = computed(() => [...(snapshot.value?.liveStats.ribbons ?? [])].sort((a,b)=>Number(isSmallRibbon(a.ribbonKey))-Number(isSmallRibbon(b.ribbonKey))))
const ownLiveDamage = computed(() => snapshot.value?.liveStats.selfEnemyDamage)
const settlementTarget = ref<HTMLDialogElement | null>(null)
const battleEndTime = computed(() => dataset.value?.timing.battleEndSeconds ?? dataset.value?.timing.battleResultSeconds)
const battleEnded = computed(() => {
  return battleEndTime.value !== undefined && currentTime.value >= battleEndTime.value
})
const battleMapResult = computed(() => {
  if (!battleEnded.value || !dataset.value) return null
  const { settlement } = dataset.value
  if (!settlementAvailabilityAllowsResult(settlement.availability)) return null
  return presentSettlementResultValue(settlement.finalResult)
    ?? presentSettlementTeamResult(settlement.winningTeamId, ownEntry.value?.teamId)
})
const scoreRows = computed(() => snapshot.value?.scores ?? [])

const teamRoster = computed(() => ({
  friendly: orderShipsByClass(dataset.value?.roster.filter((entry) => entry.team === 'friendly') ?? []),
  // D20.H1：只镜像敌方的舰种分组次序（潜艇靠中心、航母靠边），同舰种内部顺序保持稳定。
  enemy: orderShipsByClass(dataset.value?.roster.filter((entry) => entry.team === 'enemy') ?? [], { mirror: true }),
}))
const friendlyScore = computed(() => scoreRows.value.find((score) => score.team === 'friendly'))
const enemyScore = computed(() => scoreRows.value.find((score) => score.team === 'enemy'))
const scoreTarget = computed(() => dataset.value?.scoreTarget)
const scoreTargetUsable = computed(() => hasTrustedScoreTarget(scoreTarget.value?.teamWinScore, scoreTarget.value?.source))
const scoreTargetValue = computed(() => scoreTargetUsable.value ? scoreTarget.value?.teamWinScore : undefined)
const scoreTargetSource = computed(() => scoreTargetUsable.value ? scoreTarget.value?.source?.trim() : undefined)
const friendlyScoreProgress = computed(() => scoreProgressPercent(friendlyScore.value?.value, scoreTargetValue.value, scoreTargetSource.value))
const enemyScoreProgress = computed(() => scoreProgressPercent(enemyScore.value?.value, scoreTargetValue.value, scoreTargetSource.value))
const captureCounts = computed(() => {
  const counts = { friendly: 0, enemy: 0, contested: 0, unowned: 0 }
  for (const zone of snapshot.value?.captureZones ?? []) {
    if (!zone.state.isEnabled) continue
    if (zone.state.hasInvaders || zone.state.bothInside) {
      counts.contested += 1
    } else if (zone.state.teamId === undefined) {
      counts.unowned += 1
    } else {
      const team = teamForId(zone.state.teamId)
      if (team === 'friendly') counts.friendly += 1
      else if (team === 'enemy') counts.enemy += 1
      else counts.unowned += 1
    }
  }
  return counts
})
const captureZonesAvailable = computed(() => ['available', 'partial'].includes(dataset.value?.captureZonesCapability.availability ?? 'unknown'))
const localizedMode = computed(() => presentGameMode(dataset.value?.metadata.gameMode))
const localizedGameType = computed(() => presentGameType(dataset.value?.metadata.gameType))
const localizedModeFallback = computed(() => presentMatchGroup(dataset.value?.metadata.matchGroup))
const modeHeadline = computed(() => localizedMode.value || localizedGameType.value || localizedModeFallback.value || strings.metadataUnavailable)
const modeSubline = computed(() => localizedMode.value && localizedGameType.value ? localizedGameType.value : undefined)
const advanced=ref(false)
function dismissLayers(e:KeyboardEvent){if(e.key==='Escape')advanced.value=false}
onMounted(()=>window.addEventListener('keydown',dismissLayers))
onUnmounted(()=>window.removeEventListener('keydown',dismissLayers))
const groups=[
 {title:'战术关系',keys:['relations','captureZones','consumables']},
 {title:'视野与侦察',keys:['smoke','radar','detection']},
 {title:'武器与航空',keys:['shellSalvos','torpedoes','planes']}
]
const layerItems = computed(() => [
  { key: 'tracks', label: strings.layerTracks },
  { key: 'kills', label: strings.layerKills },
  { key: 'objectives', label: strings.layerObjectives },
  // 击沉关系箭头是独立开关（TacticalMap 只在 layers.relations 为真时绘制）。
  { key: 'relations', label: strings.layerRelations },
  { key: 'captureZones', label: strings.layerCaptureZones },
  { key: 'smoke', label: strings.layerSmoke },
  { key: 'radar', label: strings.layerRadar },
  { key: 'consumables', label: strings.layerConsumables },
  { key: 'detection', label: strings.layerDetection },
  { key: 'shellSalvos', label: strings.layerShellSalvos },
  { key: 'torpedoes', label: strings.layerTorpedoes },
  { key: 'planes', label: strings.layerPlanes },
])
/** D20.M6／D30 TP22／D35：12 个图层全部平铺在工具栏内换行；title／aria 只保留
 *  图层名称与简短可用状态，不再附数据来源解释。 */
function layerTitle(key: string): string {
  return availabilityText(layerAvailability(key))
}

/**
 * D22.G2／D24.G2：单屏布局按「窗口剩余高度」限制地图正方形边长。
 * 卡片固定件（栏头／工具栏／地图脚注）由列高与方块高之差得出，方块本身取
 * 「可用高度 − 卡片固定件」与中栏内宽中的较小值；左右栏高度使用地图整卡片外框高度，
 * 使三列底边与态势图卡片（含脚注）对齐。
 */
const mapColumn = ref<HTMLElement | null>(null)
const gridEl = ref<HTMLElement | null>(null)
const gridStyle = ref<Record<string, string>>({})
let mapColumnObserver: ResizeObserver | undefined
let measureFrame = 0
let measureTimer = 0

function measureMapColumn(): void {
  const column = mapColumn.value
  if (!column) return
  const surface = column.querySelector('.map-surface') as HTMLElement | null
  const columnRect = column.getBoundingClientRect()
  const surfaceRect = surface?.getBoundingClientRect()
  // 用文档坐标而不是视口坐标：页面滚到下方（历史／结算）后仍按「窗口顶部→地图底」计算，
  // 否则滚动会把 gridTop 变成负数、把地图算成超出视口的高度。
  const scrollY = window.scrollY || document.documentElement.scrollTop || 0
  const gridTop = (gridEl.value?.getBoundingClientRect().top ?? columnRect.top) + scrollY
  const viewportHeight = window.innerHeight || document.documentElement.clientHeight
  const cardChrome = surfaceRect ? Math.max(0, columnRect.height - surfaceRect.height) : 0
  const availableHeight = Math.max(280, viewportHeight - gridTop - 12)
  const innerWidth = Math.max(240, column.clientWidth - 16)
  const size = Math.round(Math.max(240, Math.min(innerWidth, availableHeight - cardChrome)))
  const next: Record<string, string> = { '--desk-map-size': `${size}px` }
  // 侧栏对齐地图卡片外框底边，包含地图方块下方的脚注与图例；不使用 map-surface.bottom。
  if (columnRect.height > 0) next['--desk-map-height'] = `${Math.round(columnRect.height * 100) / 100}px`
  if (gridStyle.value['--desk-map-size'] === next['--desk-map-size'] && gridStyle.value['--desk-map-height'] === next['--desk-map-height']) return
  gridStyle.value = next
}

/**
 * 地图卡片高度会在工具栏换行、字体与图标加载后变化，因此先在下一帧量一次，
 * 再补一次延时测量；只在结果变化时写回，避免与网格互相触发。
 */
function scheduleMapMeasure(): void {
  window.cancelAnimationFrame(measureFrame)
  window.clearTimeout(measureTimer)
  measureFrame = window.requestAnimationFrame(() => { measureMapColumn() })
  measureTimer = window.setTimeout(() => { measureMapColumn() }, 150)
}

function handleViewportResize(): void {
  scheduleMapMeasure()
}

function availabilityText(value: DataAvailability): string {
  if (value === 'available') return strings.availableLayer
  if (value === 'partial') return strings.layerPartial
  if (value === 'unavailable') return strings.layerUnavailable
  return strings.layerStateUnknown
}

function layerAvailability(key: string): DataAvailability {
  if (!dataset.value) return 'unknown'
  if (key === 'smoke') return dataset.value.smokeCapability.availability
  if (key === 'radar') return dataset.value.radarCapability.availability
  if (key === 'detection') return dataset.value.visibilityCapability.availability
  if (key === 'consumables') return dataset.value.consumablesCapability.availability
  if (key === 'captureZones') return dataset.value.captureZonesCapability.availability
  if (key === 'shellSalvos') return dataset.value.shellSalvosCapability.availability
  if (key === 'torpedoes') return dataset.value.torpedoesCapability.availability
  if (key === 'planes') return dataset.value.planesCapability.availability
  if (key === 'tracks') return dataset.value.ships.some((ship) => ship.tracks.length) ? 'available' : 'unavailable'
  if (key === 'kills') return dataset.value.events.some((event) => event.kind.includes('destroy')) ? 'available' : 'unavailable'
  if (key === 'relations') return dataset.value.events.some((event) => event.kind.includes('destroy')) ? 'available' : 'unavailable'
  if (key === 'objectives') return dataset.value.events.some((event) => event.kind.includes('capture')) ? 'available' : 'unavailable'
  return 'unknown'
}

function toggleLayer(key: string) {
  if (['unknown', 'unavailable'].includes(layerAvailability(key))) return
  layers.value[key] = !layers.value[key]
}

function scoreValue(value: number | undefined): string {
  return value === undefined ? strings.missingMeasurement : new Intl.NumberFormat('zh-CN').format(value)
}

/** D20.H2：aria／title 改用「我方分数／敌方分数」，去掉可见的「观测积分」措辞。 */
function scoreMeterLabel(teamScoreName: string, score: number | undefined): string {
  return `${teamScoreName}: ${scoreValue(score)} / ${scoreValue(scoreTargetValue.value)} ${strings.scoreTargetProgress}`
}

function scoreMeterTitle(teamScoreName: string, score: number | undefined): string | undefined {
  if (score === undefined) return undefined
  return scoreMeterLabel(teamScoreName, score)
}

function markOwnSilhouetteLoaded(): void {
  props.desk.resolver.privateAssets?.markAttempted('silhouette')
}

function markOwnSilhouetteFailed(): void {
  props.desk.resolver.privateAssets?.markFailed('silhouette')
}

function selectObject(objectId: string) {
  playback.selectEvent(null)
  playback.selectObject(objectId)
}

function seekFromHistory(seconds: number) {
  playback.pause()
  playback.seek(seconds)
}

function selectEvent(event: BattleEvent) {
  playback.seekToEvent(event.tSeconds, event.eventId, event.relatedObjectIds)
}

function selectedPositionLabel(): string {
  const state = snapshot.value?.ships.find((ship) => ship.objectId === selectedInfo.value?.objectId)?.position
  if (!state) return strings.unknownStatus
  // D30：同一 observed 状态按对象分流——我方舰位是"已记录"，敌舰是"当前可见"。
  const labels: Record<string, string> = {
    observed: selectedInfo.value?.team === 'friendly' ? strings.positionRecorded : strings.currentlyVisible,
    minimap_visible: strings.minimapObserved,
    interpolated: strings.interpolatedPosition,
    last_known: strings.lastKnown,
    never_observed: strings.neverObserved,
    dead: strings.sunk,
    unknown: strings.unknownStatus,
  }
  return dictionaryEntry(labels, state.state) ?? strings.unknownStatus
}

function selectedPositionHint(): string | undefined {
  const state = selectedSnapshot.value?.position.state
  if (state === 'interpolated') return strings.positionInterpolationHint
  if (state === 'minimap_visible') return strings.minimapPositionHint
}

function numberText(value: number | undefined): string {
  return value === undefined ? strings.missingMeasurement : new Intl.NumberFormat('zh-CN', { maximumFractionDigits: 0 }).format(value)
}

/**
 * 勋带的玩家可见文字。
 *
 * D30 TP19 R1：悬停 title 与图标标签都只用可读词；未知勋带的内部标识
 * （如 `RIBBON_FUTURE`）不再作为普通 title／aria 的内容。
 */
function ribbonLabel(key: string): string {
  return presentLiveRibbonLabel(key)
}

function teamForId(teamId: number | undefined): string {
  if (teamId === undefined) return 'unknown'
  return dataset.value?.roster.find((entry) => entry.teamId === teamId)?.team ?? 'unknown'
}

function loadErrorText(error: unknown): PresentedError {
  // 数据集契约错误由前端适配层生成，文案本身已是玩家可读说明（不含原始字段）。
  if (error instanceof DatasetContractError) return { message: error.message }
  return presentError(error, 'desk')
}

/**
 * 数据装载。
 *
 * 服务器会话按 `replayId` 走 API；公开样例按 `publication_id` 走其只读路由，
 * 二者共用 manifest/chunk 校验与适配。只有本地数据包直接使用内存 dataset。
 */
async function loadDataset() {
  const generation = ++loadGeneration
  loading.value = true
  arrivalVisible.value = props.desk.kind === 'server' || props.desk.kind === 'sample'
  mapReady.value = false
  arrivalShip.value = {}
  loadError.value = null
  dataset.value = null
  chatMessages.value = undefined
  showChat.value = false
  chunkProgress.value = { loadedChunks: 0, totalChunks: 0, chunkId: '' }
  try {
    let loaded: ReplayDataset
    if (props.desk.kind === 'local') {
      loaded = props.desk.dataset
    } else if (props.desk.kind === 'sample') {
      loaded = await loadReplayDataset(
        props.desk.publicationId,
        (progress) => {
          if (generation === loadGeneration) chunkProgress.value = progress
        },
        (manifest) => {
          if (generation !== loadGeneration) return
          const own = manifest.roster.find((entry) => entry.is_self)
          arrivalShip.value = { name: own?.ship_name ?? undefined, assetKey: own?.ship_asset_key ?? undefined }
        },
        { publicSampleId: props.desk.publicationId },
      )
    } else {
      loaded = await loadReplayDataset(props.desk.replayId, (progress) => {
        if (generation === loadGeneration) chunkProgress.value = progress
      }, (manifest) => {
        if (generation !== loadGeneration) return
        const own = manifest.roster.find((entry) => entry.is_self)
        arrivalShip.value = { name: own?.ship_name ?? undefined, assetKey: own?.ship_asset_key ?? undefined }
      }, { guestAnalysisId: props.desk.guestAnalysisId })
    }
    if (generation !== loadGeneration) return
    applyDataset(loaded)
    if (props.desk.kind === 'server') void loadChat(props.desk, generation)
  } catch (error) {
    if (generation !== loadGeneration) return
    loadError.value = loadErrorText(error)
    arrivalVisible.value = false
  } finally {
    if (generation === loadGeneration) loading.value = false
  }
}

/** 装载后的播放区间与图层默认值：服务器与本地模式共用，保证操作台体验一致。 */
function applyDataset(loaded: ReplayDataset) {
  dataset.value = loaded
  playback.setRange(loaded.timing.startSeconds, loaded.timing.recordedEndSeconds)
  for (const key of Object.keys(layers.value)) layers.value[key] = ['tracks', 'kills', 'objectives'].includes(key)
  layers.value.smoke = ['available', 'partial'].includes(loaded.smokeCapability.availability)
  layers.value.detection = ['available', 'partial'].includes(loaded.visibilityCapability.availability)
  layers.value.captureZones = ['available', 'partial'].includes(loaded.captureZonesCapability.availability)
}

function setRate(value: number) {
  const rate = value as PlaybackRate
  if (playbackRates.includes(rate)) playback.setRate(rate)
}

function seekFromTimeSlider(value: number) {
  const recordedEnd = dataset.value?.timing.recordedEndSeconds
  if (recordedEnd === undefined || !Number.isFinite(value)) return
  playback.seek(playbackTimeFromRangeValue(value, timeSliderMaximum.value, recordedEnd))
}

function setMobilePane(value: string) {
  if (value === 'roster' || value === 'map' || value === 'events') mobilePane.value = value
}

onMounted(() => {
  // D20.M3：非开发态先问服务端官方资源是否可用，不可用则所有官方图标逐项回退自绘。
  // D26 TP11：本地 v1 旧包不探测官方资源状态，保证从进入本地起零网络请求。
  // D29：本地 v2 纯数据包与服务器回放一样需要网站资源，先探测一次（只读 GET），
  // 不可用时逐项自绘并如实说明，不把“网站未配置”误报为“包内资源缺失”。
  const needsOfficialAssetProbe = props.desk.resolver.sourceKind === 'official'
    && (props.desk.kind === 'server' || props.desk.kind === 'sample'
      || (props.desk.kind === 'local' && props.desk.schemaVersion === 2))
  if (needsOfficialAssetProbe) void refreshOfficialAssetsAvailability()
  void loadDataset()
  // D22.G2：地图边长按实际窗口高度换算，窗口尺寸变化时重新测量。
  window.addEventListener('resize', handleViewportResize)
})

onUnmounted(() => {
  loadGeneration += 1
  mapColumnObserver?.disconnect()
  mapColumnObserver = undefined
  window.removeEventListener('resize', handleViewportResize)
  window.cancelAnimationFrame(measureFrame)
  window.clearTimeout(measureTimer)
})

// 地图栏只在加载完成后才存在，因此观察器必须跟随 ref 建立（onMounted 时它还是 null）。
watch(mapColumn, (element) => {
  mapColumnObserver?.disconnect()
  if (element && 'ResizeObserver' in window) {
    mapColumnObserver = new ResizeObserver(() => measureMapColumn())
    mapColumnObserver.observe(element)
  }
  scheduleMapMeasure()
}, { flush: 'post' })

watch(() => props.desk, () => void loadDataset())
watch(snapshot, () => scheduleMapMeasure(), { flush: 'post' })
watch([shipNames, playerNames], () => scheduleMapMeasure(), { flush: 'post' })
</script>

<template>
  <section class="desk-root" :inert="arrivalVisible || undefined">
    <ReplayArrival v-if="arrivalVisible" :ready="mapReady && !loading" :ship-name="arrivalShip.name" :silhouette-src="arrivalSilhouette" :loaded-chunks="chunkProgress.loadedChunks" :total-chunks="chunkProgress.totalChunks" @finished="arrivalVisible = false" @back="emit('back')" />
    <header class="desk-topbar">
      <div class="desk-topbar__head">
        <div class="desk-topbar__identity">
          <div class="desk-brand">
            <button v-if="!isLocal" class="icon-button desk-back" type="button" :aria-label="strings.goBack" @click="emit('back')">←</button>
            <BrandMark :size="32" />
          </div>
          <div v-if="dataset" class="desk-map-name"><span class="section-kicker">{{ strings.mapLabel }}</span><b>{{ dataset.metadata.mapDisplayName || dataset.metadata.mapName || strings.metadataUnavailable }}</b></div>
          <!-- D26 TP11：本地播放的醒目标记；文件未上传、无服务器到期概念。 -->
          <span v-if="isLocal" class="desk-local-badge">战术复盘</span>
          <span v-else-if="isGuest" class="desk-local-badge">游客单局只读</span>
          <span v-else-if="isSample" class="desk-local-badge" :title="publicSampleDescription.identityPolicy">公开样例 · 只读</span>
        </div>
        <!-- D25.3：模式／开局时间／当前时刻独立成上排 meta grid，在剩余宽度内均匀分布；
             不进入比分中心组，按钮固定在最右端。D35：来源与时间基准说明行已删除。 -->
        <div v-if="dataset" class="desk-topbar__meta" :aria-label="strings.overviewStats">
          <div class="desk-meta-pair"><small>{{ strings.mode }}</small><b>{{ modeHeadline }}</b><span v-if="modeSubline">{{ modeSubline }}</span></div>
          <div class="desk-meta-pair"><small>{{ strings.startTime }}</small><b>{{ dataset.metadata.startTimeRaw || strings.metadataUnavailable }}</b></div>
          <div class="desk-meta-pair desk-meta-pair--time"><small>{{ strings.observedNow }}</small><b>{{ formatReplayTime(currentTime) }} <span>/ {{ formatReplayTime(dataset.timing.recordedEndSeconds) }}</span></b></div>
        </div>
        <div class="desk-top-actions">
          <!-- D26 TP11：本地文件说明与"保存当前时刻图片"；本地模式不渲染服务器导出面板。
               D35：删除资源来源／数量／版本等工程说明，只保留已选文件名。 -->

          <LocalSnapshotExport
            v-if="dataset && isLocal"
            :dataset="dataset"
            :t-seconds="currentTime"
            :layers="layers"
            :name-mode="mapNameMode"
            :terrain-url="localTerrainUrl"
            :own-object-id="ownEntry?.objectId"
          />
          <button v-else-if="dataset && !isGuest && !isSample" class="button button--gold button--small" type="button" :title="strings.exportTitle" @click="showExport = true">{{ strings.exportTitle }}</button>
          <button class="button button--quiet button--small" type="button" @click="emit('back')">{{ isLocal ? (fromToday ? '返回今日战绩' : '返回回放库') : isGuest ? '返回游客首页' : isSample ? '返回首页' : strings.replayLibrary }}</button>
        </div>
      </div>
      <!-- D22.G2：品牌栏与信息栏合并为一条紧凑条；原独立信息条（积分／占点／视角）并入此处。
           D25.2：对局组落在与地图列相同的网格列，中心轴与真实 map-surface 中心一致。 -->
      <div v-if="dataset" class="desk-topbar__overview">
        <div class="desk-scoreboard" :aria-label="strings.overviewStats">
          <div class="desk-scoreboard__team desk-scoreboard__team--friendly">
            <div class="desk-scoreboard__ships" :aria-label="strings.friendly">
              <IconGlyph v-for="entry in teamRoster.friendly" :key="entry.objectId" kind="class" :name="entry.shipClass" :label="presentShipClass(entry.shipClass)" :size="18" tint="var(--friendly)" :class="{ 'desk-scoreboard__ship--sunk': shipSnapshotById.get(entry.objectId)?.position.state === 'dead' }" />
            </div>
          </div>
          <div class="desk-scoreboard__center">
            <div v-if="captureZonesAvailable" class="desk-hud-zones" :aria-label="strings.hudCaptureControl">
              <b>{{ strings.hudCaptureControl }}</b>
              <div class="desk-hud-zones__counts">
                <span class="desk-hud-zones__count desk-hud-zones__count--friendly"><small>{{ strings.hudFriendlyCount }}</small><strong>{{ captureCounts.friendly }}</strong></span>
                <span class="desk-hud-zones__count desk-hud-zones__count--contested"><small>{{ strings.hudContestedCount }}</small><strong>{{ captureCounts.contested }}</strong></span>
                <span class="desk-hud-zones__count desk-hud-zones__count--enemy"><small>{{ strings.hudEnemyCount }}</small><strong>{{ captureCounts.enemy }}</strong></span>
                <span class="desk-hud-zones__count desk-hud-zones__count--unowned"><small>{{ strings.hudUnownedCount }}</small><strong>{{ captureCounts.unowned }}</strong></span>
              </div>
            </div>
            <!-- D20.H3：只有真实样本 + 可信量程才画进度；缺失时整条不画，避免 0% 实心进度暗示。 -->
            <div
              v-if="scoreTargetUsable && (friendlyScoreProgress !== undefined || enemyScoreProgress !== undefined)"
              class="desk-scoreboard__scoreline desk-scoreboard__scoreline--measured"
              role="group"
              :aria-label="`${strings.scoreTargetProgress} · ${scoreValue(scoreTargetValue)}`"
            >
              <span
                v-if="friendlyScoreProgress !== undefined"
                class="desk-scoreboard__score-meter desk-scoreboard__score-meter--friendly"
                :style="{ '--score-progress': `${friendlyScoreProgress}%` }"
                role="meter"
                :aria-label="scoreMeterLabel(strings.friendlyScoreName, friendlyScore?.value)"
                :aria-valuemin="0"
                :aria-valuemax="100"
                :aria-valuenow="friendlyScoreProgress"
                :aria-valuetext="`${scoreValue(friendlyScore?.value)} / ${scoreValue(scoreTargetValue)} (${Math.round(friendlyScoreProgress)}%)`"
                :title="scoreMeterTitle(strings.friendlyScoreName, friendlyScore?.value)"
              />
              <span v-else class="desk-scoreboard__score-meter desk-scoreboard__score-meter--empty" aria-hidden="true" />
              <span
                v-if="enemyScoreProgress !== undefined"
                class="desk-scoreboard__score-meter desk-scoreboard__score-meter--enemy"
                :style="{ '--score-progress': `${enemyScoreProgress}%` }"
                role="meter"
                :aria-label="scoreMeterLabel(strings.enemyScoreName, enemyScore?.value)"
                :aria-valuemin="0"
                :aria-valuemax="100"
                :aria-valuenow="enemyScoreProgress"
                :aria-valuetext="`${scoreValue(enemyScore?.value)} / ${scoreValue(scoreTargetValue)} (${Math.round(enemyScoreProgress)}%)`"
                :title="scoreMeterTitle(strings.enemyScoreName, enemyScore?.value)"
              />
              <span v-else class="desk-scoreboard__score-meter desk-scoreboard__score-meter--empty" aria-hidden="true" />
            </div>
            <!-- D20.H2：可见文案只留队名与真实分数；末次记录时间不再直接显示，数据与
                 lastObservedSeconds 仍在 scorepair 的 title／aria 中可追溯。 -->
            <div class="desk-scoreboard__scorepair">
              <div class="desk-scoreboard__score-side desk-scoreboard__score-side--friendly">
                <small>{{ strings.friendly }}</small>
                <b :title="scoreMeterTitle(strings.friendlyScoreName, friendlyScore?.value)" :aria-label="`${strings.friendlyScoreName} ${scoreValue(friendlyScore?.value)}`">{{ scoreValue(friendlyScore?.value) }}</b>
              </div>
              <span class="desk-scoreboard__score-separator" aria-hidden="true">:</span>
              <div class="desk-scoreboard__score-side desk-scoreboard__score-side--enemy">
                <small>{{ strings.enemy }}</small>
                <b :title="scoreMeterTitle(strings.enemyScoreName, enemyScore?.value)" :aria-label="`${strings.enemyScoreName} ${scoreValue(enemyScore?.value)}`">{{ scoreValue(enemyScore?.value) }}</b>
              </div>
            </div>
          </div>
          <div class="desk-scoreboard__team desk-scoreboard__team--enemy">
            <div class="desk-scoreboard__ships" :aria-label="strings.enemy">
              <IconGlyph v-for="entry in teamRoster.enemy" :key="entry.objectId" kind="class" :name="entry.shipClass" :label="presentShipClass(entry.shipClass)" :size="18" tint="var(--enemy)" :class="{ 'desk-scoreboard__ship--sunk': shipSnapshotById.get(entry.objectId)?.position.state === 'dead' }" />
            </div>
          </div>
        </div>
      </div>
    </header>

    <div v-if="loading" class="desk-state desk-state--loading" :aria-hidden="arrivalVisible || undefined">
      <span class="radar-loader" aria-hidden="true"></span>
      <h1>{{ strings.deskLoading }}</h1>
      <p v-if="chunkProgress.totalChunks">{{ strings.loadingChunks }} {{ chunkProgress.loadedChunks }} / {{ chunkProgress.totalChunks }}</p>
      <p v-else>{{ strings.stageLoadingManifest }}</p>
    </div>
    <section v-else-if="loadError || !dataset || !snapshot" class="desk-state desk-state--error">
      <div class="empty-stamp">WBR</div><h1>{{ strings.deskUnavailable }}</h1>
      <ErrorNotice v-if="loadError" :error="loadError" />
      <p v-else role="status">{{ strings.deskUnavailableBody }}</p>
      <button class="button button--outline" type="button" @click="loadDataset">{{ strings.retry }}</button>
      <button class="text-button" type="button" @click="emit('back')">{{ strings.goBack }}</button>
    </section>

    <template v-else>

      <section class="playback-bar playback-bar--compact" :aria-label="strings.playbackControls">
        <div class="playback-bar__transport">
          <button class="icon-button" type="button" :aria-label="strings.replay" :title="strings.replay" @click="playback.replay">↺</button>
          <button class="button button--primary playback-toggle" type="button" :aria-label="playbackState.isPlaying ? strings.pause : strings.play" @click="playback.toggle">{{ playbackState.isPlaying ? strings.pause : strings.play }}</button>
          <button class="icon-button skip-button" type="button" :aria-label="strings.skipBack" :title="strings.skipBack" @click="playback.skip(-5)">−5</button>
          <button class="icon-button skip-button" type="button" :aria-label="strings.skipForward" :title="strings.skipForward" @click="playback.skip(5)">+5</button>
        </div>
        <div class="playback-bar__range">
          <div class="playback-bar__time"><b>{{ formatReplayTime(currentTime) }}</b><span>{{ playbackState.isPlaying ? strings.play : playbackState.isEnded ? strings.endOfRecording : strings.pause }}</span><span>{{ strings.recordedUntil }} {{ formatReplayTime(dataset.timing.recordedEndSeconds) }}</span></div>
          <input class="time-range" type="range" min="0" :max="timeSliderMaximum" :step="playbackTimeRangeStepSeconds" :value="timeSliderValue" :aria-label="strings.playhead" @pointerdown="playback.pause" @input="seekFromTimeSlider(Number(($event.target as HTMLInputElement).value))" />
        </div>
        <div class="rate-picker" role="group" :aria-label="strings.rate">
          <span>{{ strings.rate }}</span>
          <div class="rate-picker__options">
            <button v-for="rate in playbackRates" :key="rate" type="button" :aria-pressed="playbackState.rate === rate" :class="{ 'rate-choice--active': playbackState.rate === rate }" @click="setRate(rate)">{{ rate }}{{ strings.rateSuffix }}</button>
          </div>
        </div>
      </section>

      <nav class="desk-mobile-tabs" :aria-label="strings.mobilePanels">
        <button v-for="tab in [
          { key: 'roster', label: strings.rosterPanel },
          { key: 'map', label: strings.mapLabel },
          { key: 'events', label: strings.eventsPanel },
        ]" :key="tab.key" type="button" :class="{ 'desk-mobile-tabs__active': mobilePane === tab.key }" @click="setMobilePane(tab.key)">{{ tab.label }}</button>
      </nav>

      <main ref="gridEl" class="desk-grid" :style="gridStyle">
        <aside class="desk-column desk-column--roster" :class="{ 'desk-column--mobile-hidden': mobilePane !== 'roster' }">
          <header class="desk-column__head"><div><p class="section-kicker">{{ strings.players }}</p><h2>{{ strings.rosterPanel }}</h2></div><span>{{ dataset.roster.length.toString().padStart(2, '0') }}</span></header>
          <RosterPanel :dataset="dataset" :snapshot="snapshot" :selected-object-ids="playbackState.selectedObjectIds" @select="selectObject" />
        </aside>

        <section ref="mapColumn" class="desk-column desk-column--map" :class="{ 'desk-column--mobile-hidden': mobilePane !== 'map' }">
          <header class="desk-column__head desk-map-heading"><div><p class="section-kicker">{{ strings.teams }} · {{ dataset.metadata.playersPerTeam }} × {{ dataset.metadata.teamsCount }}</p><h2>{{ strings.mapLabel }}</h2></div><div class="map-heading-actions"><span class="map-heading-time">{{ formatReplayTime(currentTime) }}</span></div></header>
          <!-- D20.M6：12 个图层全部平铺在工具栏内换行；不再有「更多图层」浮层，
               不可用原因保留在 title／aria-label，地图名称不得高于工具栏。 -->
          <div class="map-toolbar-area">
            <div class="map-toolbar">
              <div class="map-toolbar__layers" role="group" :aria-label="strings.layers">
                <button v-for="item in layerItems.slice(0,3)" :key="item.key" class="layer-chip" :class="{ 'layer-chip--on': layers[item.key], 'layer-chip--disabled': ['unknown', 'unavailable'].includes(layerAvailability(item.key)) }" type="button" :disabled="['unknown', 'unavailable'].includes(layerAvailability(item.key))" :aria-pressed="layers[item.key]" :aria-label="`${item.label} · ${layerTitle(item.key)}`" :title="layerTitle(item.key)" @click="toggleLayer(item.key)">
                  <span class="layer-chip__mark"></span>{{ ['航迹','击沉','占点'][layerItems.indexOf(item)] }}
                </button>
                <button class="layer-chip moreLayers" :aria-expanded="advanced" @click="advanced=!advanced">更多图层 {{advanced?'▴':'▾'}}</button>
                <template v-if="advanced">
                  <div class="layerDismiss" @click="advanced=false"></div>
                  <div class="layerMenu" @keydown.esc="advanced=false">
                    <div v-for="g in groups" :key="g.title"><b>{{g.title}}</b>
                    <button v-for="item in layerItems.filter(x=>g.keys.includes(x.key))" :key="item.key" class="layer-chip" :class="{ 'layer-chip--on': layers[item.key], 'layer-chip--disabled': ['unknown', 'unavailable'].includes(layerAvailability(item.key)) }" type="button" :disabled="['unknown', 'unavailable'].includes(layerAvailability(item.key))" :aria-pressed="layers[item.key]" :aria-label="`${item.label} · ${layerTitle(item.key)}`" :title="layerTitle(item.key)" @click="toggleLayer(item.key)">
                  <span class="layer-chip__mark"></span>{{ item.label }}
                </button>
                    </div>
                    <footer>灰色图层在本场不可用<button @click="advanced=false">完成</button></footer>
                  </div>
                </template>
              </div>
              <div class="map-toolbar__settings">
                <div class="map-name-control" role="group" :aria-label="strings.mapNameMode"><span>{{ strings.mapNameMode }}</span><button type="button" :aria-pressed="mapNameMode === 'ship'" :class="{ 'is-active': mapNameMode === 'ship' }" @click="mapNameMode = 'ship'">{{ strings.mapNameModeShip }}</button><button type="button" :aria-pressed="mapNameMode === 'player'" :class="{ 'is-active': mapNameMode === 'player' }" @click="mapNameMode = 'player'">{{ strings.mapNameModePlayer }}</button><button type="button" :aria-pressed="mapNameMode === 'off'" :class="{ 'is-active': mapNameMode === 'off' }" @click="mapNameMode = 'off'">{{ strings.mapNameModeOff }}</button></div>

                <button ref="mapExpandTrigger" class="map-expand-button" type="button" :aria-label="strings.mapExpand" :aria-pressed="mapExpanded" @click="mapExpanded = !mapExpanded">
                  <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M6 2H2v4m8-4h4v4M2 10v4h4m8-4v4h-4" /></svg>
                  {{ strings.mapExpand }}
                </button>
              </div>
            </div>
          </div>
          <TacticalMap
            :dataset="dataset" :snapshot="snapshot" :ship-names="shipNames" :player-names="playerNames"
            :selected-object-ids="playbackState.selectedObjectIds" :selected-event-id="playbackState.selectedEventId" :layers="layers"
            :icon-source="iconSource" :battle-result="battleMapResult" v-model:expanded="mapExpanded"
            @settlement="settlementTarget?.showModal()" :ended="battleEnded"
            @focus-expand-trigger="mapExpandTrigger?.focus()"
            @ready="mapReady = true"
            @select-object="selectObject" @select-event="selectEvent" @clear-selection="playback.clearSelection"
          />
        </section>

        <aside class="desk-column desk-column--events" :class="{ 'desk-column--mobile-hidden': mobilePane !== 'events' }">
          <header class="desk-column__head"><div><p class="section-kicker">{{ strings.eventTimeColumn }}</p><h2>{{ showChat ? strings.replayChat : strings.eventsPanel }}</h2></div><span>{{ showChat ? visibleChat.length : dataset.events.length }}</span></header>
          <details v-if="selectedInfo" class="selected-inspection selected-inspection--compact">
            <summary class="selected-inspection__compact-summary">
              <span class="section-kicker">{{ strings.selectedObject }}</span>
              <span class="selected-inspection__compact-identity">
                <IconGlyph class="selected-class-icon" kind="class" :name="selectedInfo.shipClass" :label="presentShipClass(selectedInfo.shipClass)" :size="15" />
                <span class="selected-inspection__compact-name"><b>{{ selectedInfo.shipName || strings.shipNameUnknown }}</b><small>{{ selectedInfo.playerName || strings.playerUnknown }}</small></span>
              </span>
              <span class="state-pill" :title="selectedPositionHint()">{{ selectedPositionLabel() }}</span>
            </summary>
            <div class="selected-inspection__stats"><span><small>{{ strings.hpValueLabel }}</small><b>{{ numberText(selectedSnapshot?.hp?.value) }} / {{ numberText(selectedSnapshot?.maxHp?.value) }}</b></span></div>
          </details>
          <details class="own-review">
            <summary class="own-review__summary">
              <span class="own-review__heading">{{ strings.ownReview }}　伤害 {{ numberText(ownLiveDamage?.value ?? 0) }}<span class="ribbonToggle">勋带与状态</span></span>
              <b>{{ ownEntry?.shipName || strings.shipNameUnknown }}</b>
              <small>{{ ownEntry?.playerName || strings.playerUnknown }}</small>
              <!-- D20.O1：收起态复用同一舰影＋水平 HP 填色与精确读数（compact 40px，宽度自适应）。 -->
              <OwnHullGauge
                v-if="ownEntry"
                class="own-review__summary-gauge"
                compact
                :hp="ownSnapshot?.hp?.value"
                :max-hp="ownSnapshot?.maxHp?.value"
                :hp-percent="ownHpPercent"
                :label="strings.ownHullDurability"
                :silhouette-src="ownSilhouetteSrc"
                @loaded="markOwnSilhouetteLoaded"
                @failed="markOwnSilhouetteFailed"
              />
            </summary>
            <div class="own-review__body">
            <template v-if="ownEntry && ownSnapshot">
              <!-- D22.O2／O3：舰名／玩家名与舰影＋血量只保留摘要行一套，展开体不再重复，
                   也不再渲染舰影下方的普通 HP 条；精确读数仍由摘要的舰影计承担。 -->
              <section class="own-review__burning" :aria-label="strings.ownLiveStatus">
                <b>{{ strings.ownLiveStatus }}</b>
                <div class="own-review__burning-counts">
                  <span :aria-label="`${strings.burningFire} ×${numberText(ownBurning.fire)}`">
                    <StatusStateIcon kind="fire" :label="strings.burningFire" :size="17" />
                    <strong>{{ strings.burningFire }} ×{{ numberText(ownBurning.fire) }}</strong>
                  </span>
                  <span :aria-label="`${strings.burningFlood} ×${numberText(ownBurning.flood)}`">
                    <StatusStateIcon kind="flood" :label="strings.burningFlood" :size="17" />
                    <strong>{{ strings.burningFlood }} ×{{ numberText(ownBurning.flood) }}</strong>
                  </span>
                </div>
              </section>
              <div class="own-review__stats"><span><small>{{ strings.ownRelativeSpeed }}</small><b>{{ ownSpeedKnots === undefined ? strings.missingMeasurement : `${Math.round(ownSpeedKnots)} 节` }}</b></span></div>
              <section class="own-review__live" :aria-label="strings.ownReview">
                <div class="own-review__live-metric">
                  <div><b>{{ strings.ownLiveDamage }}</b></div>
                  <strong>{{ numberText(ownLiveDamage?.value ?? 0) }}</strong>
                </div>
                <div class="own-review__live-status own-review__live-status--ribbons">
                  <b>{{ strings.ownLiveRibbons }}</b>
                  <span v-if="!ownLiveRibbonCounts.length">0</span>
                  <div v-else class="own-review__ribbon-list">
                    <span v-for="ribbon in ownLiveRibbonCounts" :key="ribbon.ribbonKey" :title="ribbonLabel(ribbon.ribbonKey)">
                      <IconGlyph kind="ribbon" :asset-key="liveRibbonAssetKey(ribbon.ribbonKey)" :label="ribbonLabel(ribbon.ribbonKey)" :size="isSmallRibbon(ribbon.ribbonKey)?22:36" />
                      <b>×{{ ribbon.count }}</b>
                    </span>
                  </div>
                </div>
                <!-- D20.O5：逐舰部件损伤无可用数据源，整块移除，不保留空显示。 -->
              </section>
              <section v-if="ownActiveConsumableGroups.length" class="own-review__consumables" :aria-label="strings.layerConsumables">
                <div class="own-review__consumable-icons">
                  <span v-for="group in ownActiveConsumableGroups" :key="group.kind" :title="presentConsumableKind(group.kind)" :aria-label="`${presentConsumableKind(group.kind)} × ${group.count}`">
                    <IconGlyph kind="consumable" :name="group.kind" :label="presentConsumableKind(group.kind) || strings.unknownConsumableType" :size="28" :source="iconSource" />
                    <strong v-if="group.count > 1">×{{ group.count }}</strong>
                  </span>
                </div>
              </section>
            </template>
            <p v-else class="muted-copy">{{ strings.noOwnShip }}</p>
            </div>
          </details>
          <div v-if="chatMessages" class="replay-activity" role="group" :aria-label="strings.eventTimeColumn">
            <button type="button" :aria-pressed="!showChat" @click="showChat = false">{{ strings.eventsPanel }}</button>
            <button type="button" :aria-pressed="showChat" @click="showChat = true">{{ strings.replayChat }}</button>
          </div>
          <div v-if="showChat" class="replay-chat event-list" :aria-label="strings.replayChat">
            <p v-if="!visibleChat.length" class="panel-empty">{{ strings.replayChatEmpty }}</p>
            <div v-for="(message, index) in visibleChat" :key="visibleChat.length - index" class="replay-chat__row">
              <time>{{ message.t_s < 0 ? '−' : '' }}{{ formatReplayTime(Math.abs(message.t_s)) }}</time>
              <div>
                <small>{{ chatLabels[message.channel] }}</small> <b>{{ message.sender }}</b>
                <p>{{ message.text }}</p>
              </div>
            </div>
          </div>
          <EventPanel v-show="!showChat" :dataset="dataset" :events="dataset.events" :current-time="currentTime" :selected-event-id="playbackState.selectedEventId" :selected-object-ids="playbackState.selectedObjectIds" @select="selectEvent" />
        </aside>
      </main>

      <StateHistory :dataset="dataset" :current-time="currentTime" @seek="seekFromHistory" />
      <dialog v-if="battleEnded" ref="settlementTarget" class="settlement-target" :aria-label="strings.ownReviewGoSettlement" @click.self="settlementTarget?.close()">
        <div class="settlement-actions"><button type="button" class="own-review__settlement-link" @click="settlementTarget?.close()">{{ strings.close }}</button></div>
        <SettlementCard :dataset="dataset" />
      </dialog>
    </template>

    <!-- D26 TP11：本地模式不渲染服务器导出面板（服务器导出需要 replayId 与出图任务）。 -->
    <div v-if="showExport && dataset && !isLocal && !isGuest && !isSample" class="modal-backdrop" role="presentation" @click.self="showExport = false" @keydown.esc.window="showExport = false">
      <section class="modal-sheet export-modal" role="dialog" aria-modal="true" :aria-label="strings.exportTitle" tabindex="-1">
        <header class="modal-sheet__head"><div><p class="section-kicker">WBR / {{ strings.exportTitle }}</p><h2>{{ strings.exportTitle }}</h2></div><button class="icon-button" type="button" :aria-label="strings.close" :title="strings.close" @click="showExport = false">×</button></header>
        <ExportPanel :replay-id="deskServerId" :dataset="dataset" :t-seconds="currentTime" :focus-ids="playbackState.selectedObjectIds" :icon-source="iconSource" />
      </section>
    </div>
  </section>
</template>
