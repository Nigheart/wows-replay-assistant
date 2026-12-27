/**
 * 图标资源可用性探测（CSS mask 渲染专用）。
 *
 * 背景：`IconGlyph` 的 `class` 舰种图标用 `mask-image` 上色；mask 资源 404 时元素不会
 * 绘制，也没有 `<img>` 那样的 error 事件。这里用浏览器原生的图片加载事件做一次探测，
 * 探测成功才用官方 mask，否则由调用方回退既有自绘舰种形状。
 *
 * 约束（最小实现，不做全局轮询）：
 * - 只探测当前 src，一次一个 `Image`，结果回调一次；
 * - 结果按 URL 做**有界**缓存（失败也缓存），避免同一 URL 反复 404；
 * - `blob:` 是包内 object URL（零网络），不缓存，避免会话结束后仍持有已释放 URL；
 * - `cancel()` 解绑事件并清超时；卸载或切上下文后的迟到响应不会回写。
 */

export type ImageProbeResult = 'ok' | 'fail'

export interface ImageProbeHandle {
  /** 放弃本次探测；迟到响应不会再回调。 */
  cancel: () => void
}

export interface ImageProbeOptions {
  /** 默认 4000 ms；超时按不可用处理。 */
  timeoutMs?: number
  /** 测试注入点：默认 `() => new Image()`。 */
  createImage?: () => HTMLImageElement
}

const CACHE_LIMIT = 128
const DEFAULT_TIMEOUT_MS = 4000
const probeCache = new Map<string, ImageProbeResult>()

/** 读取已缓存的探测结果；未探测过返回 `undefined`。 */
export function cachedImageProbe(src: string): ImageProbeResult | undefined {
  return probeCache.get(src)
}

/** 记录探测结果；`blob:` 不进入缓存，缓存有界（超限淘汰最早写入项）。 */
export function rememberImageProbe(src: string, result: ImageProbeResult): void {
  if (!src || src.startsWith('blob:')) return
  if (probeCache.has(src)) probeCache.delete(src)
  probeCache.set(src, result)
  while (probeCache.size > CACHE_LIMIT) {
    const oldest = probeCache.keys().next().value
    if (oldest === undefined) break
    probeCache.delete(oldest)
  }
}

/** 清空缓存；仅供测试与整体上下文重置使用。 */
export function resetImageProbeCache(): void {
  probeCache.clear()
}

/**
 * 探测一个图片 URL 是否可加载。
 *
 * @param src 要探测的 URL（http(s) 路由或 object URL）
 * @param settle 结果回调；每个 handle 最多回调一次
 */
export function startImageProbe(
  src: string,
  settle: (result: ImageProbeResult) => void,
  options: ImageProbeOptions = {},
): ImageProbeHandle {
  const cached = cachedImageProbe(src)
  if (cached) {
    settle(cached)
    return { cancel: () => undefined }
  }

  const createImage = options.createImage ?? (() => new Image())
  const timeoutMs = options.timeoutMs ?? DEFAULT_TIMEOUT_MS
  let done = false
  let image: HTMLImageElement | undefined
  let timer: ReturnType<typeof setTimeout> | undefined

  const cleanup = (): void => {
    if (timer !== undefined) {
      clearTimeout(timer)
      timer = undefined
    }
    if (image) {
      image.onload = null
      image.onerror = null
    }
  }

  const finish = (result: ImageProbeResult): void => {
    if (done) return
    done = true
    cleanup()
    rememberImageProbe(src, result)
    settle(result)
  }

  try {
    image = createImage()
    image.onload = () => finish('ok')
    image.onerror = () => finish('fail')
    timer = setTimeout(() => finish('fail'), timeoutMs)
    image.src = src
  } catch {
    // 无 Image 或赋值失败：按不可用处理，由调用方回退自绘形状。
    done = true
    cleanup()
    settle('fail')
  }

  return {
    cancel: () => {
      if (done) return
      done = true
      cleanup()
      // 不重置 src：取消不应再触发新请求；事件已解绑，迟到响应不会回写。
      image = undefined
    },
  }
}
