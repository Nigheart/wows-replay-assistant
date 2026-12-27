import { readonly, shallowRef } from 'vue'

export type PlaybackDiagnosticRate = 0.5 | 1 | 2 | 4 | 8

export interface PlaybackPerformanceBucket {
  second: number
  browserRafCallbacks: number
  playbackTicks: number
  mapDraws: number
}

export interface PlaybackPerformanceReport {
  enabled: boolean
  phase: 'idle' | 'sampling' | 'complete'
  rate?: PlaybackDiagnosticRate
  sampleDurationSeconds: number
  elapsedSeconds: number
  browserRafCallbacks: number
  playbackTicks: number
  distinctMapDraws: number
  playbackFps: number
  mapDrawFps: number
  browserRafIntervalP95Ms?: number
  browserRafIntervalMaxMs?: number
  minimumPlaybackTicksPerSecond?: number
  minimumMapDrawsPerSecond?: number
  frameIntervalP95Ms?: number
  frameIntervalMaxMs?: number
  snapshotQueryP95Ms?: number
  snapshotQueryMaxMs?: number
  mapDrawP95Ms?: number
  mapDrawMaxMs?: number
  seekCount: number
  seekP95Ms?: number
  seekMaxMs?: number
  pauseResponseMs?: number
  postSampleSeekCount: number
  postSampleSeekP95Ms?: number
  postSampleSeekMaxMs?: number
  postSamplePauseResponseMs?: number
  buckets: PlaybackPerformanceBucket[]
}

interface SampleSession {
  rate: PlaybackDiagnosticRate
  startedAt: number
  active: boolean
  onComplete?: () => void
  browserRafCallbacks: number
  playbackTicks: number
  distinctMapDraws: number
  previousBrowserRaf?: number
  previousPlaybackTick?: number
  previousDrawnTime?: number
  pendingSeek?: { targetSeconds: number; startedAt: number; postSample: boolean }
  pendingPauseStartedAt?: number
  pendingPauseIsPostSample?: boolean
  pauseResponseMs?: number
  postSamplePauseResponseMs?: number
  browserRafIntervalMs: number[]
  frameIntervalsMs: number[]
  snapshotQueryMs: number[]
  mapDrawMs: number[]
  seekMs: number[]
  postSampleSeekMs: number[]
  buckets: PlaybackPerformanceBucket[]
}

const SAMPLE_DURATION_SECONDS = 30
const SAMPLE_DURATION_MS = SAMPLE_DURATION_SECONDS * 1000
const ENABLED = import.meta.env.DEV

const reportState = shallowRef<PlaybackPerformanceReport>({
  enabled: ENABLED,
  phase: 'idle',
  sampleDurationSeconds: SAMPLE_DURATION_SECONDS,
  elapsedSeconds: 0,
  browserRafCallbacks: 0,
  playbackTicks: 0,
  distinctMapDraws: 0,
  playbackFps: 0,
  mapDrawFps: 0,
  seekCount: 0,
  postSampleSeekCount: 0,
  buckets: [],
})

let session: SampleSession | undefined
let browserRafId = 0
let publishTimer = 0
let finishTimer = 0

function emptyBuckets(): PlaybackPerformanceBucket[] {
  return Array.from({ length: SAMPLE_DURATION_SECONDS }, (_, index) => ({
    second: index + 1,
    browserRafCallbacks: 0,
    playbackTicks: 0,
    mapDraws: 0,
  }))
}

function percentile(values: readonly number[], fraction: number): number | undefined {
  if (!values.length) return undefined
  const sorted = [...values].sort((left, right) => left - right)
  return sorted[Math.min(sorted.length - 1, Math.ceil(sorted.length * fraction) - 1)]
}

function currentElapsedMs(activeSession: SampleSession, now = performance.now()): number {
  return Math.max(0, Math.min(SAMPLE_DURATION_MS, now - activeSession.startedAt))
}

function bucketFor(activeSession: SampleSession, now: number): PlaybackPerformanceBucket | undefined {
  const elapsed = now - activeSession.startedAt
  if (elapsed < 0 || elapsed >= SAMPLE_DURATION_MS) return undefined
  return activeSession.buckets[Math.floor(elapsed / 1000)]
}

function publish(activeSession: SampleSession, phase: PlaybackPerformanceReport['phase'], now = performance.now()) {
  const elapsedMs = currentElapsedMs(activeSession, now)
  const elapsedSeconds = elapsedMs / 1000
  const completedBuckets = phase === 'complete'
    ? activeSession.buckets
    : activeSession.buckets.slice(0, Math.min(activeSession.buckets.length, Math.floor(elapsedSeconds)))
  reportState.value = {
    enabled: ENABLED,
    phase,
    rate: activeSession.rate,
    sampleDurationSeconds: SAMPLE_DURATION_SECONDS,
    elapsedSeconds,
    browserRafCallbacks: activeSession.browserRafCallbacks,
    playbackTicks: activeSession.playbackTicks,
    distinctMapDraws: activeSession.distinctMapDraws,
    playbackFps: elapsedMs > 0 ? activeSession.playbackTicks * 1000 / elapsedMs : 0,
    mapDrawFps: elapsedMs > 0 ? activeSession.distinctMapDraws * 1000 / elapsedMs : 0,
    browserRafIntervalP95Ms: percentile(activeSession.browserRafIntervalMs, 0.95),
    browserRafIntervalMaxMs: activeSession.browserRafIntervalMs.length
      ? Math.max(...activeSession.browserRafIntervalMs)
      : undefined,
    ...(completedBuckets.length ? {
      minimumPlaybackTicksPerSecond: Math.min(...completedBuckets.map((bucket) => bucket.playbackTicks)),
      minimumMapDrawsPerSecond: Math.min(...completedBuckets.map((bucket) => bucket.mapDraws)),
    } : {}),
    frameIntervalP95Ms: percentile(activeSession.frameIntervalsMs, 0.95),
    frameIntervalMaxMs: activeSession.frameIntervalsMs.length ? Math.max(...activeSession.frameIntervalsMs) : undefined,
    snapshotQueryP95Ms: percentile(activeSession.snapshotQueryMs, 0.95),
    snapshotQueryMaxMs: activeSession.snapshotQueryMs.length ? Math.max(...activeSession.snapshotQueryMs) : undefined,
    mapDrawP95Ms: percentile(activeSession.mapDrawMs, 0.95),
    mapDrawMaxMs: activeSession.mapDrawMs.length ? Math.max(...activeSession.mapDrawMs) : undefined,
    seekCount: activeSession.seekMs.length,
    seekP95Ms: percentile(activeSession.seekMs, 0.95),
    seekMaxMs: activeSession.seekMs.length ? Math.max(...activeSession.seekMs) : undefined,
    pauseResponseMs: activeSession.pauseResponseMs,
    postSampleSeekCount: activeSession.postSampleSeekMs.length,
    postSampleSeekP95Ms: percentile(activeSession.postSampleSeekMs, 0.95),
    postSampleSeekMaxMs: activeSession.postSampleSeekMs.length
      ? Math.max(...activeSession.postSampleSeekMs)
      : undefined,
    postSamplePauseResponseMs: activeSession.postSamplePauseResponseMs,
    buckets: activeSession.buckets.map((bucket) => ({ ...bucket })),
  }
}

function stopSamplingTimers() {
  if (browserRafId) cancelAnimationFrame(browserRafId)
  if (publishTimer) window.clearInterval(publishTimer)
  if (finishTimer) window.clearTimeout(finishTimer)
  browserRafId = 0
  publishTimer = 0
  finishTimer = 0
}

function finish(activeSession: SampleSession, invokeCallback: boolean) {
  if (!activeSession.active) return
  activeSession.active = false
  stopSamplingTimers()
  publish(activeSession, 'complete')
  if (invokeCallback) activeSession.onComplete?.()
}

function sampleBrowserRaf(now: number) {
  const activeSession = session
  if (!activeSession?.active) return
  const bucket = bucketFor(activeSession, now)
  if (bucket) bucket.browserRafCallbacks += 1
  activeSession.browserRafCallbacks += 1
  if (activeSession.previousBrowserRaf !== undefined) {
    activeSession.browserRafIntervalMs.push(Math.max(0, now - activeSession.previousBrowserRaf))
  }
  activeSession.previousBrowserRaf = now
  browserRafId = requestAnimationFrame(sampleBrowserRaf)
}

/** Start an isolated 30-second DEV capture. The completion callback runs after the report is frozen. */
export function startPlaybackSample(rate: PlaybackDiagnosticRate, onComplete?: () => void): boolean {
  if (!ENABLED) return false
  if (session?.active) finish(session, false)
  stopSamplingTimers()
  const now = performance.now()
  const activeSession: SampleSession = {
    rate,
    startedAt: now,
    active: true,
    onComplete,
    browserRafCallbacks: 0,
    playbackTicks: 0,
    distinctMapDraws: 0,
    browserRafIntervalMs: [],
    frameIntervalsMs: [],
    snapshotQueryMs: [],
    mapDrawMs: [],
    seekMs: [],
    postSampleSeekMs: [],
    buckets: emptyBuckets(),
  }
  session = activeSession
  reportState.value = {
    enabled: true,
    phase: 'sampling',
    rate,
    sampleDurationSeconds: SAMPLE_DURATION_SECONDS,
    elapsedSeconds: 0,
    browserRafCallbacks: 0,
    playbackTicks: 0,
    distinctMapDraws: 0,
    playbackFps: 0,
    mapDrawFps: 0,
    seekCount: 0,
    postSampleSeekCount: 0,
    buckets: activeSession.buckets.map((bucket) => ({ ...bucket })),
  }
  browserRafId = requestAnimationFrame(sampleBrowserRaf)
  publishTimer = window.setInterval(() => {
    if (session?.active) publish(session, 'sampling')
  }, 1000)
  finishTimer = window.setTimeout(() => finish(activeSession, true), SAMPLE_DURATION_MS)
  return true
}

export function resetPlaybackSample() {
  if (session?.active) finish(session, false)
  session = undefined
  stopSamplingTimers()
  reportState.value = {
    enabled: ENABLED,
    phase: 'idle',
    sampleDurationSeconds: SAMPLE_DURATION_SECONDS,
    elapsedSeconds: 0,
    browserRafCallbacks: 0,
    playbackTicks: 0,
    distinctMapDraws: 0,
    playbackFps: 0,
    mapDrawFps: 0,
    seekCount: 0,
    postSampleSeekCount: 0,
    buckets: [],
  }
}

export const playbackDiagnostics = readonly(reportState)
export const isPlaybackDiagnosticsEnabled = ENABLED

export function recordPlaybackTick(now: number) {
  const activeSession = session
  if (!ENABLED || !activeSession?.active) return
  const bucket = bucketFor(activeSession, now)
  if (!bucket) return
  if (activeSession.previousPlaybackTick !== undefined) {
    activeSession.frameIntervalsMs.push(Math.max(0, now - activeSession.previousPlaybackTick))
  }
  activeSession.previousPlaybackTick = now
  activeSession.playbackTicks += 1
  bucket.playbackTicks += 1
}

export function recordSnapshotQuery(durationMs: number) {
  const activeSession = session
  if (!ENABLED || !activeSession?.active || !Number.isFinite(durationMs) || durationMs < 0) return
  activeSession.snapshotQueryMs.push(durationMs)
}

export function recordSeekStarted(targetSeconds: number) {
  const activeSession = session
  const postSample = reportState.value.phase === 'complete'
  if (!ENABLED || !activeSession || (!activeSession.active && !postSample) || !Number.isFinite(targetSeconds)) return
  activeSession.pendingSeek = { targetSeconds, startedAt: performance.now(), postSample }
}

export function recordPauseRequested() {
  const activeSession = session
  const postSample = reportState.value.phase === 'complete'
  if (!ENABLED || !activeSession || (!activeSession.active && !postSample)) return
  const requestedAt = performance.now()
  activeSession.pendingPauseStartedAt = requestedAt
  activeSession.pendingPauseIsPostSample = postSample
  requestAnimationFrame(() => requestAnimationFrame(() => {
    if (session !== activeSession || activeSession.pendingPauseStartedAt !== requestedAt) return
    const responseMs = performance.now() - requestedAt
    if (activeSession.pendingPauseIsPostSample) activeSession.postSamplePauseResponseMs = responseMs
    else activeSession.pauseResponseMs = responseMs
    activeSession.pendingPauseStartedAt = undefined
    activeSession.pendingPauseIsPostSample = undefined
    if (!activeSession.active) publish(activeSession, 'complete')
  }))
}

export function recordMapDraw(durationMs: number, tSeconds: number) {
  const activeSession = session
  if (!ENABLED || !activeSession || (!activeSession.active && reportState.value.phase !== 'complete') || !Number.isFinite(durationMs) || durationMs < 0) return
  const now = performance.now()
  if (activeSession.pendingSeek && Math.abs(activeSession.pendingSeek.targetSeconds - tSeconds) <= 0.001) {
    const elapsedMs = Math.max(0, now - activeSession.pendingSeek.startedAt)
    if (activeSession.pendingSeek.postSample) activeSession.postSampleSeekMs.push(elapsedMs)
    else activeSession.seekMs.push(elapsedMs)
    activeSession.pendingSeek = undefined
    if (!activeSession.active) publish(activeSession, 'complete', now)
  }
  if (!activeSession.active) return
  activeSession.mapDrawMs.push(durationMs)
  if (activeSession.previousDrawnTime !== undefined && Math.abs(activeSession.previousDrawnTime - tSeconds) <= 0.000001) return
  activeSession.previousDrawnTime = tSeconds
  const bucket = bucketFor(activeSession, now)
  if (!bucket) return
  activeSession.distinctMapDraws += 1
  bucket.mapDraws += 1
}
