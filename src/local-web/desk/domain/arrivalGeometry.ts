export interface ArrivalGeometry {
  blackMask: string
  x: number; y: number; width: number; height: number
  inside: { x: number; y: number; width: number; height: number }
  viewportWidth: number; viewportHeight: number
}

/** 轮廓内部最大实心矩形，不能用图片外接框替代铺屏条件。 */
export function opaqueRectangle(alpha: Uint8ClampedArray, width: number, height: number) {
  const columns = new Array<number>(width).fill(0)
  let best = { x: 0, y: 0, width: 0, height: 0 }
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) columns[x] = alpha[(y * width + x) * 4 + 3] > 240 ? columns[x] + 1 : 0
    const stack: number[] = []
    for (let x = 0; x <= width; x++) {
      const current = x === width ? 0 : columns[x]
      while (stack.length && columns[stack[stack.length - 1]] > current) {
        const top = stack.pop()!
        const left = stack.length ? stack[stack.length - 1] + 1 : 0
        const w = x - left, h = columns[top]
        if (w * h > best.width * best.height) best = { x: left, y: y - h + 1, width: w, height: h }
      }
      stack.push(x)
    }
  }
  return best
}

export function arrivalTransform(g: ArrivalGeometry, progress: number) {
  const p = Math.min(1, Math.max(0, progress))
  const target = Math.max(g.viewportWidth / g.inside.width, g.viewportHeight / g.inside.height) * 1.06
  const scale = 1 + (target - 1) * p
  const cx = g.inside.x + g.inside.width / 2, cy = g.inside.y + g.inside.height / 2
  const tx = g.viewportWidth / 2 - cx, ty = g.viewportHeight / 2 - cy
  return `translate(${cx + tx * p} ${cy + ty * p}) scale(${scale}) translate(${-cx} ${-cy})`
}
