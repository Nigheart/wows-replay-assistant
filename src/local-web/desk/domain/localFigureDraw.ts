/**
 * 时刻简图的 Canvas 执行层（D26 TP11）。
 *
 * 只做"图元 → Canvas 2D"的机械绘制；图元本身由 `buildLocalSnapshotFigure` 生成
 * （纯函数、可测、保证不泄漏未来数据）。底图通过 object URL 或同源 URL 载入，
 * 载入失败时跳过 `image` 图元（图元里已有"底图不可用"文案）。
 */

import type { FigurePrimitive, LocalFigure } from './localFigure'

export interface DrawLocalFigureOptions {
  /** 底图 URL（object URL 或同源官方 URL）；缺省或载入失败时跳过 image 图元。 */
  terrainUrl?: string
}

async function loadImage(url: string): Promise<HTMLImageElement | undefined> {
  return new Promise((resolve) => {
    const image = new Image()
    image.decoding = 'async'
    image.onload = () => resolve(image)
    image.onerror = () => resolve(undefined)
    image.src = url
  })
}

function applyDash(context: CanvasRenderingContext2D, dash?: number[]): void {
  context.setLineDash(dash ?? [])
}

function drawPrimitive(
  context: CanvasRenderingContext2D,
  primitive: FigurePrimitive,
  terrain: HTMLImageElement | undefined,
): void {
  switch (primitive.kind) {
    case 'rect': {
      if (primitive.fill) {
        context.fillStyle = primitive.fill
        context.fillRect(primitive.x, primitive.y, primitive.width, primitive.height)
      }
      if (primitive.stroke) {
        context.strokeStyle = primitive.stroke
        context.strokeRect(primitive.x, primitive.y, primitive.width, primitive.height)
      }
      return
    }
    case 'line': {
      context.beginPath()
      context.strokeStyle = primitive.stroke
      context.lineWidth = primitive.width
      applyDash(context, primitive.dash)
      context.moveTo(primitive.x1, primitive.y1)
      context.lineTo(primitive.x2, primitive.y2)
      context.stroke()
      applyDash(context, undefined)
      return
    }
    case 'circle': {
      context.beginPath()
      context.arc(primitive.x, primitive.y, primitive.radius, 0, Math.PI * 2)
      if (primitive.fill) {
        context.fillStyle = primitive.fill
        context.fill()
      }
      if (primitive.stroke) {
        context.strokeStyle = primitive.stroke
        context.lineWidth = primitive.width ?? 1
        context.stroke()
      }
      return
    }
    case 'polygon': {
      if (primitive.points.length < 2) return
      context.beginPath()
      const [first, ...rest] = primitive.points
      context.moveTo(first[0], first[1])
      for (const point of rest) context.lineTo(point[0], point[1])
      context.closePath()
      if (primitive.fill) {
        context.fillStyle = primitive.fill
        context.fill()
      }
      if (primitive.stroke) {
        context.strokeStyle = primitive.stroke
        context.lineWidth = primitive.width ?? 1
        context.stroke()
      }
      return
    }
    case 'text': {
      context.fillStyle = primitive.fill
      context.font = `${primitive.weight ?? 400} ${primitive.size}px "Microsoft YaHei UI", "Microsoft YaHei", system-ui, sans-serif`
      context.textAlign = primitive.align ?? 'left'
      context.textBaseline = 'alphabetic'
      context.fillText(primitive.text, primitive.x, primitive.y)
      return
    }
    case 'image': {
      if (!terrain) return
      context.drawImage(terrain, primitive.x, primitive.y, primitive.width, primitive.height)
      return
    }
  }
}

/** 按顺序绘制全部图元；底图先加载，失败时只跳过 image 图元。 */
export async function drawLocalFigure(
  context: CanvasRenderingContext2D,
  figure: LocalFigure,
  options: DrawLocalFigureOptions = {},
): Promise<void> {
  const needsTerrain = figure.primitives.some((primitive) => primitive.kind === 'image')
  const terrain = needsTerrain && options.terrainUrl ? await loadImage(options.terrainUrl) : undefined
  for (const primitive of figure.primitives) {
    drawPrimitive(context, primitive, terrain)
  }
}
