import { onMounted, onUnmounted, ref } from 'vue'
import { recordPauseRequested, recordPlaybackTick, recordSeekStarted } from './playbackDiagnostics'

export const playbackRates = [0.5, 1, 2, 4, 8] as const
export type PlaybackRate = (typeof playbackRates)[number]

export const playbackTimeRangeStepSeconds = 0.1

export function playbackTimeRangeMaximum(recordedEndSeconds: number, stepSeconds = playbackTimeRangeStepSeconds): number {
  if (!Number.isFinite(recordedEndSeconds)) return 0
  if (!Number.isFinite(stepSeconds) || stepSeconds <= 0) return Math.max(0, recordedEndSeconds)
  const scaledEnd = Math.max(0, recordedEndSeconds) / stepSeconds
  const floatingPointTolerance = Number.EPSILON * Math.max(1, Math.abs(scaledEnd)) * 4
  const lastTick = Math.floor(scaledEnd + floatingPointTolerance) * stepSeconds
  return recordedEndSeconds > 0 && lastTick === 0 ? stepSeconds : lastTick
}

export function playbackTimeFromRangeValue(value: number, sliderMaximum: number, recordedEndSeconds: number): number {
  // range 会把 853.9000000000001 序列化成 853.9，末格要落到真实结束时刻。
  const tolerance = Number.EPSILON * Math.max(1, Math.abs(sliderMaximum)) * 4
  return value >= sliderMaximum - tolerance ? recordedEndSeconds : value
}

export interface PlaybackState {
  tSeconds: number
  isPlaying: boolean
  isEnded: boolean
  rate: PlaybackRate
  selectedObjectIds: string[]
  selectedEventId: string | null
}

export function usePlayback(startSeconds: number, endSeconds: number) {
  const range = ref({ startSeconds, endSeconds: Math.max(startSeconds, endSeconds) })
  const state = ref<PlaybackState>({
    tSeconds: startSeconds,
    isPlaying: false,
    isEnded: false,
    rate: 1,
    selectedObjectIds: [],
    selectedEventId: null,
  })
  let frameId = 0
  let previousFrame = 0

  function stopFrame() {
    if (frameId) cancelAnimationFrame(frameId)
    frameId = 0
    previousFrame = 0
  }

  function pause() {
    if (state.value.isPlaying) recordPauseRequested()
    state.value.isPlaying = false
    stopFrame()
  }

  function tick(now: number) {
    if (!state.value.isPlaying) return
    recordPlaybackTick(now)
    if (previousFrame === 0) previousFrame = now
    const elapsedSeconds = Math.max(0, (now - previousFrame) / 1000)
    previousFrame = now
    const next = state.value.tSeconds + elapsedSeconds * state.value.rate
    if (next >= range.value.endSeconds) {
      state.value.tSeconds = range.value.endSeconds
      state.value.isPlaying = false
      state.value.isEnded = true
      stopFrame()
      return
    }
    state.value.tSeconds = next
    frameId = requestAnimationFrame(tick)
  }

  function play() {
    if (state.value.tSeconds >= range.value.endSeconds) {
      state.value.tSeconds = range.value.startSeconds
      state.value.isEnded = false
    }
    if (state.value.isPlaying) return
    state.value.isPlaying = true
    previousFrame = 0
    frameId = requestAnimationFrame(tick)
  }

  function toggle() {
    if (state.value.isPlaying) pause()
    else play()
  }

  function seek(tSeconds: number) {
    state.value.tSeconds = Math.min(range.value.endSeconds, Math.max(range.value.startSeconds, tSeconds))
    recordSeekStarted(state.value.tSeconds)
    state.value.isEnded = state.value.tSeconds >= range.value.endSeconds
    if (state.value.isEnded) pause()
  }

  function setRate(rate: PlaybackRate) {
    if (state.value.isPlaying && previousFrame !== 0) {
      const now = performance.now()
      const next = state.value.tSeconds + ((now - previousFrame) / 1000) * state.value.rate
      if (next >= range.value.endSeconds) {
        state.value.tSeconds = range.value.endSeconds
        state.value.isEnded = true
        pause()
      } else {
        state.value.tSeconds = next
      }
      previousFrame = now
    }
    state.value.rate = rate
  }

  function setRange(startSeconds: number, endSeconds: number) {
    pause()
    range.value = { startSeconds, endSeconds: Math.max(startSeconds, endSeconds) }
    state.value.tSeconds = startSeconds
    state.value.isEnded = false
    state.value.selectedObjectIds = []
    state.value.selectedEventId = null
  }

  function replay() {
    pause()
    state.value.tSeconds = startSeconds
    state.value.isEnded = false
    state.value.selectedEventId = null
  }

  function selectObject(objectId: string, additive = false) {
    const current = state.value.selectedObjectIds
    state.value.selectedObjectIds = additive
      ? current.includes(objectId) ? current.filter((id) => id !== objectId) : [...current, objectId]
      : current.length === 1 && current[0] === objectId ? [] : [objectId]
  }

  function selectEvent(eventId: string | null) {
    state.value.selectedEventId = eventId
  }

  function clearSelection() {
    state.value.selectedObjectIds = []
    state.value.selectedEventId = null
  }

  function seekToEvent(tSeconds: number, eventId: string, objectIds: string[]) {
    pause()
    seek(tSeconds)
    state.value.selectedEventId = eventId
    state.value.selectedObjectIds = [...new Set(objectIds)]
  }

  function skip(seconds: number) {
    seek(state.value.tSeconds + seconds)
  }

  function onVisibilityChange() {
    if (document.hidden) pause()
  }

  onMounted(() => document.addEventListener('visibilitychange', onVisibilityChange))
  onUnmounted(() => {
    document.removeEventListener('visibilitychange', onVisibilityChange)
    stopFrame()
  })

  return { state, play, pause, toggle, seek, setRate, setRange, replay, selectObject, selectEvent, clearSelection, seekToEvent, skip }
}
