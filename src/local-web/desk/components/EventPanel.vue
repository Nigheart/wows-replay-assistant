<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import type { BattleEvent, ReplayDataset } from '../domain/types'
import { formatReplayTime } from '../domain/history'
import { parseCapturePointChange, parseRecordedDurationSeconds, presentBurningFlagsAdded, presentConsumableKind, presentShipClass, strings } from '../strings'
import { capturePointLabel } from '../domain/mapPresentation'
import IconGlyph from './IconGlyph.vue'

const props = defineProps<{
  dataset: ReplayDataset
  events: BattleEvent[]
  currentTime: number
  selectedEventId: string | null
  selectedObjectIds: string[]
}>()

const emit = defineEmits<{ select: [event: BattleEvent] }>()
type EventFilter = 'all' | 'kills' | 'objectives' | 'combat'
const filter = ref<EventFilter>('all')
const search = ref('')
const showFutureEvents = ref(false)
const showSupportingEvents = ref(false)
const filterOptions: Array<{ key: EventFilter; label: string }> = [
  { key: 'all', label: strings.eventFilterAll },
  { key: 'kills', label: strings.eventKindKill },
  { key: 'objectives', label: strings.eventKindCapture },
  { key: 'combat', label: strings.eventFilterCombat },
]

const entryById = computed(() => new Map(props.dataset.roster.map((item) => [item.objectId, item])))
const sortedEvents = computed(() => props.events.slice().sort((left, right) => left.tSeconds - right.tSeconds || left.stableOrder - right.stableOrder))
const eventById = computed(() => new Map(props.events.map((event) => [event.eventId, event])))
const searchNeedle = computed(() => search.value.trim().toLocaleLowerCase())
const candidateEvents = computed(() => sortedEvents.value.filter((event) => {
  const categoryMatch = filter.value === 'all'
    || (filter.value === 'kills' && isKill(event))
    || (filter.value === 'objectives' && isObjective(event))
    || (filter.value === 'combat' && isCombat(event))
  if (!categoryMatch) return false
  const needle = searchNeedle.value
  if (!needle) return true
  const related = event.relatedObjectIds.map((id) => entryById.value.get(id)).filter(Boolean)
  const text = [
    eventKindLabel(event), event.detail, event.cause,
    ...related.flatMap((item) => [item?.playerName, item?.shipName, item?.shipClass]),
    entryById.value.get(event.actorObjectId ?? '')?.playerName,
    entryById.value.get(event.targetObjectId ?? '')?.shipName,
  ].filter(Boolean).join(' ').toLocaleLowerCase()
  return text.includes(needle)
}))
const candidateEventIds = computed(() => new Set(candidateEvents.value.map((event) => event.eventId)))
const keyCandidates = computed(() => candidateEvents.value.filter(isKeyEvent))
const hideFuture = computed(() => !showFutureEvents.value)
const supportingCandidates = computed(() => filter.value === 'all' ? candidateEvents.value.filter((event) => !isKeyEvent(event)) : [])

function visibleBoundary(events: readonly BattleEvent[]): number {
  let low = 0
  let high = events.length
  while (low < high) {
    const middle = (low + high) >>> 1
    if (events[middle].tSeconds <= props.currentTime) low = middle + 1
    else high = middle
  }
  return low
}

const prefixCache = new WeakMap<BattleEvent[], { boundary: number; items: BattleEvent[] }>()
function visiblePrefix(events: BattleEvent[], boundary: number): BattleEvent[] {
  const cached = prefixCache.get(events)
  if (cached?.boundary === boundary) return cached.items
  const prefix = events.slice(0, boundary)
  prefixCache.set(events, { boundary, items: prefix })
  return prefix
}

const filteredEvents = computed(() => hideFuture.value
  ? visiblePrefix(candidateEvents.value, visibleBoundary(candidateEvents.value))
  : candidateEvents.value)
const shownEvents = computed(()=>{
 const list=filter.value==='all'&&!showFutureEvents.value&&!showSupportingEvents.value&&!searchNeedle.value?keyEvents.value:filteredEvents.value
 return showFutureEvents.value?list:[...list].reverse()
})
const selectedEvent = computed(() => eventById.value.get(props.selectedEventId ?? ''))
const selectedIsHidden = computed(() => !!selectedEvent.value && !candidateEventIds.value.has(selectedEvent.value.eventId))
const keyEvents = computed(() => filter.value === 'all'
  ? visiblePrefix(keyCandidates.value, visibleBoundary(keyCandidates.value))
  : keyCandidates.value)
const supportingEvents = computed(() => filter.value === 'all'
  ? visiblePrefix(supportingCandidates.value, visibleBoundary(supportingCandidates.value))
  : [])

function isKeyEvent(event: BattleEvent): boolean {
  return isKill(event) || isObjective(event)
}

watch(() => [props.selectedEventId, props.currentTime, filter.value] as const, ([selectedEventId, currentTime, selectedFilter]) => {
  if (selectedFilter !== 'all' || !selectedEventId) return
  const event = eventById.value.get(selectedEventId)
  if (event && event.tSeconds <= currentTime && !isKeyEvent(event)) showSupportingEvents.value = true
})

function isFuture(event: BattleEvent): boolean {
  return event.tSeconds > props.currentTime
}

function isRelatedToSelection(event: BattleEvent): boolean {
  if (!props.selectedObjectIds.length) return false
  const relatedIds = new Set([
    ...event.relatedObjectIds,
    ...(event.actorObjectId ? [event.actorObjectId] : []),
    ...(event.targetObjectId ? [event.targetObjectId] : []),
  ])
  return props.selectedObjectIds.some((objectId) => relatedIds.has(objectId))
}

function isKill(event: BattleEvent): boolean { return event.kind.includes('destroy') || event.kind.includes('kill') }
function isObjective(event: BattleEvent): boolean { return event.kind.includes('capture') || event.kind.includes('owner_changed') }
function isCombat(event: BattleEvent): boolean { return event.kind.includes('fire') || event.kind.includes('consumable') }

function eventKindLabel(event: BattleEvent): string {
  if (isKill(event)) return strings.eventKindKill
  if (event.kind === 'ship_first_observed') return strings.eventKindFirstObserved
  if (event.kind === 'capture_owner_changed') return strings.eventKindCaptureOwner
  if (isObjective(event)) return strings.eventKindCapture
  if (event.kind === 'fire_started') return strings.eventKindFire
  if (event.kind === 'consumable_activated') return strings.eventKindConsumable
  return strings.eventKindOther
}

function captureOwnerLabel(teamId: number | null): string {
  if (teamId === null) return strings.captureUnowned
  const relation = props.dataset.roster.find((entry) => entry.teamId === teamId)?.team
  if (relation === 'friendly') return strings.friendly
  if (relation === 'enemy') return strings.enemy
  return ''
}

function eventSummary(event: BattleEvent): string {
  if (event.kind === 'fire_started') {
    return `${actorLabel(event)}　${presentBurningFlagsAdded(event.cause) ?? strings.damageStatusChange}`
  }
  if (event.kind === 'capture_owner_changed') {
    const change = parseCapturePointChange(event.detail)
    if (!change) return strings.captureOwnershipChange
    const letter = capturePointLabel('capture_zone:' + change.index, 'Known(Control)')
    const point = letter ? letter + ' 点' : strings.capturePointLabel
    if (change.currentTeamId === null) return point + '已中立'
    const owner = captureOwnerLabel(change.currentTeamId)
    return owner ? owner + '占领 ' + point : point + '已被占领'
  }
  if (event.kind === 'consumable_activated') {
    const kind = presentConsumableKind(event.cause) ?? strings.unknownConsumableType
    const duration = parseRecordedDurationSeconds(event.detail)
    const durationText = duration === undefined
      ? ''
      : `　${strings.recordedDuration} ${new Intl.NumberFormat('zh-CN', { maximumFractionDigits: 1 }).format(duration)} 秒`
    return `${actorLabel(event)}　${kind}${strings.consumableActivated}${durationText}`
  }
  if (isKill(event)) return `${actorLabel(event)} → ${targetLabel(event)}`
  if (event.kind === 'ship_first_observed') return `${actorLabel(event)}　${strings.eventFirstObservedSummary}`
  return actorLabel(event)
}

function relatedNames(event: BattleEvent): string[] {
  return event.relatedObjectIds.map((id) => {
    const entry = entryById.value.get(id)
    return entry ? `${entry.shipName || strings.shipNameUnknown}　${entry.playerName || strings.playerUnknown}` : strings.eventObjectUnknown
  })
}

function actorLabel(event: BattleEvent): string {
  const entry = entryById.value.get(event.actorObjectId ?? '')
  return entry ? `${entry.playerName || strings.playerUnknown}　${entry.shipName || strings.shipNameUnknown}` : strings.eventObjectUnknown
}

function targetLabel(event: BattleEvent): string {
  const entry = entryById.value.get(event.targetObjectId ?? '')
  return entry ? `${entry.playerName || strings.playerUnknown}　${entry.shipName || strings.shipNameUnknown}` : strings.eventObjectUnknown
}

function entryFor(objectId?: string) {
  return objectId ? entryById.value.get(objectId) : undefined
}

function playerName(objectId?: string): string {
  return entryFor(objectId)?.playerName || strings.eventObjectUnknown
}

function shipName(objectId?: string): string {
  return entryFor(objectId)?.shipName || strings.shipNameUnknown
}

function shipClassLabel(objectId?: string): string {
  const shipClass = entryFor(objectId)?.shipClass
  return shipClass ? presentShipClass(shipClass) : strings.classUnknown
}

function identityTeamClass(objectId?: string): string {
  return `kill-identity--${entryFor(objectId)?.team ?? 'unknown'}`
}

function timeLabel(event: BattleEvent): string {
  return formatReplayTime(event.tSeconds)
}

function selectFilter(value: EventFilter) {
  filter.value = value
  const event = selectedEvent.value
  if (value === 'all' && event && event.tSeconds <= props.currentTime && !isKeyEvent(event)) {
    showSupportingEvents.value = true
  }
}
</script>

<template>
  <div class="event-panel">
    <div class="event-filters" role="group" :aria-label="strings.events">
      <button v-for="choice in filterOptions" :key="choice.key" type="button" :class="{ 'event-filter--active': filter === choice.key }" @click="selectFilter(choice.key)">{{ choice.key==='all'?'关键事件':choice.key==='objectives'?'占点':choice.key==='combat'?'战斗状态':choice.label }}</button>
    </div>
    <div class="event-rule"><span>{{showFutureEvents?'按时间顺序':'最近发生优先'}}　{{shownEvents.length}} 条</span><label class="event-future-toggle">
      <input v-model="showFutureEvents" type="checkbox" />
      显示后续事件
    </label></div>
    <label class="event-search">
      <span class="visually-hidden">{{ strings.eventSearch }}</span>
      <span aria-hidden="true">⌕</span>
      <input v-model="search" type="search" :placeholder="strings.eventSearch" />
    </label>
    <div class="event-list" :aria-label="strings.events">
      <button
        v-if="filter === 'all' && !showFutureEvents && !searchNeedle && supportingEvents.length"
        class="event-supporting-toggle"
        type="button"
        :aria-expanded="showSupportingEvents"
        @click="showSupportingEvents = !showSupportingEvents"
      >
        <span>{{showSupportingEvents?'收起':'展开'}}位置与状态记录</span><b>{{ supportingEvents.length }}</b><i>{{ showSupportingEvents ? '−' : '+' }}</i>
      </button>
      <div v-if="filter === 'all' && !showFutureEvents && !keyEvents.length && !showSupportingEvents && !searchNeedle && supportingEvents.length" class="event-key-empty">{{ strings.noKeyEventsAtTime }}</div>
      <button
        v-for="event in shownEvents"
        :key="event.eventId"
        class="event-row"
        :class="{ 'event-row--selected': selectedEventId === event.eventId, 'event-row--future': isFuture(event), 'event-row--related': isRelatedToSelection(event) }"
        :data-kind="isKill(event)?'kill':isObjective(event)?'area':'state'"
        type="button"
        :aria-pressed="selectedEventId === event.eventId"
        @click="emit('select', event)"
      >
        <time>{{ timeLabel(event) }}</time>
        <span class="event-row__kind">{{ eventKindLabel(event) }}<i v-if="isFuture(event)">{{ strings.futureEvent }}</i></span>
        <span v-if="isKill(event)" class="event-row__summary event-row__summary--kill">
          <span class="kill-identity" :class="identityTeamClass(event.actorObjectId)"><b>{{ playerName(event.actorObjectId) }}</b><IconGlyph class="event-class-icon" kind="class" :name="entryFor(event.actorObjectId)?.shipClass" :label="shipClassLabel(event.actorObjectId)" :size="15" /><span>{{ shipName(event.actorObjectId) }}</span></span>
          <IconGlyph class="event-kill-icon" kind="kill" :name="event.cause" :size="15" />
          <span class="kill-identity" :class="identityTeamClass(event.targetObjectId)"><b>{{ playerName(event.targetObjectId) }}</b><IconGlyph class="event-class-icon" kind="class" :name="entryFor(event.targetObjectId)?.shipClass" :label="shipClassLabel(event.targetObjectId)" :size="15" /><span>{{ shipName(event.targetObjectId) }}</span></span>
        </span>
        <span v-else class="event-row__summary">{{ eventSummary(event) }}</span>
      </button>
      <div v-if="!filteredEvents.length" class="panel-empty">{{ searchNeedle?'没有匹配的事件':!showFutureEvents?'当前还没有此类事件，可勾选「显示后续事件」查看全场。':strings.noEvents }}</div>
    </div>
    <section v-if="selectedEvent && (!hideFuture || !isFuture(selectedEvent))" class="event-detail" :aria-label="strings.eventDetail">
      <p class="section-kicker">{{ strings.eventDetail }} <span>· {{ formatReplayTime(selectedEvent.tSeconds) }}</span></p>
      <h3>{{ eventKindLabel(selectedEvent) }}</h3>
      <div v-if="isKill(selectedEvent)" class="event-detail__kill">
        <span class="kill-identity" :class="identityTeamClass(selectedEvent.actorObjectId)"><b>{{ playerName(selectedEvent.actorObjectId) }}</b><IconGlyph class="event-class-icon" kind="class" :name="entryFor(selectedEvent.actorObjectId)?.shipClass" :label="shipClassLabel(selectedEvent.actorObjectId)" :size="14" /><span>{{ shipName(selectedEvent.actorObjectId) }}</span></span>
        <IconGlyph class="event-kill-icon" kind="kill" :name="selectedEvent.cause" :size="14" />
        <span class="kill-identity" :class="identityTeamClass(selectedEvent.targetObjectId)"><b>{{ playerName(selectedEvent.targetObjectId) }}</b><IconGlyph class="event-class-icon" kind="class" :name="entryFor(selectedEvent.targetObjectId)?.shipClass" :label="shipClassLabel(selectedEvent.targetObjectId)" :size="14" /><span>{{ shipName(selectedEvent.targetObjectId) }}</span></span>
      </div>
      <p v-else class="event-detail__summary">{{ eventSummary(selectedEvent) }}</p>
      <p v-if="selectedIsHidden" class="event-detail__notice">{{ strings.selectedEventHidden }}</p>
      <!-- D35：删除原始来源／质量标记／机器字段面板；有用关联对象直接留在普通事件详情。 -->
      <p v-if="relatedNames(selectedEvent).length" class="event-detail__related">
        <small>{{ strings.relatedObjects }}</small>
        <span>{{ relatedNames(selectedEvent).join('、') }}</span>
      </p>
    </section>
  </div>
</template>
