/**
 * 舰种形状（与 `ShipSymbol` 共用的唯一来源）。
 *
 * 这里的 `outline`／`deck` 路径就是页面舰标 `ShipSymbol` 一直在用的 24×24 形状，
 * 逐字节保持不变：舰标、图例与 `IconGlyph` 的缺资源回退共用同一套形状，
 * 不新设计图标、不引入第二套风格。
 *
 * 只保存形状数据与键归一，不依赖 Vue，也不读取资源，便于单测与复用。
 */

export type ShipClassKey = 'destroyer' | 'cruiser' | 'battleship' | 'carrier' | 'submarine' | 'unknown'

export const SHIP_CLASS_KEYS: readonly ShipClassKey[] = [
  'destroyer',
  'cruiser',
  'battleship',
  'carrier',
  'submarine',
  'unknown',
] as const

/**
 * 把回放里的舰种字符串归一到六个形状键。
 *
 * 与 `ShipSymbol` 改造前的 switch 完全等价（trim + 小写，未识别一律 `unknown`）；
 * 未知舰种使用项目既有的菱形形状，不再用统一文字表达。
 */
export function shipClassKey(raw?: string): ShipClassKey {
  switch (raw?.trim().toLowerCase()) {
    case 'destroyer': return 'destroyer'
    case 'cruiser': return 'cruiser'
    case 'battleship': return 'battleship'
    case 'aircarrier':
    case 'carrier': return 'carrier'
    case 'submarine': return 'submarine'
    default: return 'unknown'
  }
}

export interface ShipClassShape {
  /** 舰体轮廓（`ShipSymbol` 模板原有的 d 字符串）。 */
  outline: string
  /** 甲板细节；未知舰种没有，保持不绘制。 */
  deck?: string
}

/** 六个形状键对应的轮廓与甲板细节；数据逐字节来自 `ShipSymbol.vue` 原实现。 */
export const SHIP_CLASS_SHAPE: Record<ShipClassKey, ShipClassShape> = {
  destroyer: {
    outline: 'M12 2.5 19.1 20 12 16.4 4.9 20 12 2.5Z',
    deck: 'M10 11h4m-3 3h2',
  },
  cruiser: {
    outline: 'M12 2 18 7.5 16.7 18.8 12 21 7.3 18.8 6 7.5 12 2Z',
    deck: 'M9 10h6m-5 3h4',
  },
  battleship: {
    outline: 'M12 1.7 20.2 7 18.8 18.4 12 22.3 5.2 18.4 3.8 7 12 1.7Z',
    deck: 'M8.5 8.5h7m-7.5 4h8',
  },
  carrier: {
    outline: 'M7 3h10l3 4v11l-3 3H7l-3-3V7l3-4Z',
    deck: 'M9 7h6m-6 3h6m-5 3h4',
  },
  submarine: {
    outline: 'M12 2.5c4 0 6.5 3.2 6.5 8.6S16 20.5 12 20.5 5.5 16.7 5.5 11.1 8 2.5 12 2.5Z',
    deck: 'M10 9h4m-2-2v4',
  },
  unknown: {
    outline: 'M12 3 20 12 12 21 4 12 12 3Z',
  },
}

/** 舰标中线（航迹方向）；`IconGlyph` 图标不绘制，舰标保持原样。 */
export const SHIP_CLASS_WAKE = 'M12 5.5v8.4'
