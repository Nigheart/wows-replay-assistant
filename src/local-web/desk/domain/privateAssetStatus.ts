/**
 * 导入数据包（private 上下文）资源可用性汇总（D26 TP10.6）。
 *
 * 导入来源的播放台使用包内私有资源（底图／舰种图标／舰船剪影），包内不收集的
 * 类别（SVG 舰标、消耗品／飞机／勋带／成就图标）按自绘显示。
 * - 组件在资源真正加载成功后登记「已尝试」类别；
 * - 图片加载失败（404／不可读）时登记失败类别，按类别去重；
 * - 只有 private 上下文持有该汇总，official／local 不创建它，避免上下文串扰。
 *
 * D35：界面不再展示资源来源／缺失回退长说明，本汇总只作为内部记录保留。
 */

import { shallowRef, type ShallowRef } from 'vue'

/** 包内资源类别；与 `.wbrpack` 资源白名单收集的三类 PNG 一一对应。 */
export type PrivateAssetKind = 'terrain' | 'classIcon' | 'silhouette'

export interface PrivateAssetStatus {
  /** 已实际读取成功的类别（按固定顺序）。 */
  attempted: readonly PrivateAssetKind[]
  /** 实际读取失败的类别（去重，固定顺序）。 */
  failed: readonly PrivateAssetKind[]
}

export interface PrivateAssetStatusHandle {
  /** 响应式状态快照；界面据此更新说明。 */
  readonly status: ShallowRef<PrivateAssetStatus>
  /** 登记一类资源已成功读取。 */
  markAttempted: (kind: PrivateAssetKind) => void
  /** 登记一类资源读取失败；重复登记只保留一次。 */
  markFailed: (kind: PrivateAssetKind) => void
}

/** 固定顺序，保证文案不随组件上报顺序变化。 */
const KIND_ORDER: readonly PrivateAssetKind[] = ['terrain', 'classIcon', 'silhouette']

/**
 * 创建私有资源状态汇总。
 *
 * `status` 用 `shallowRef` 整体替换，界面只读；重复成功／失败不会产生新对象，
 * 避免无意义的重渲染。
 */
export function createPrivateAssetStatus(): PrivateAssetStatusHandle {
  const attempted = new Set<PrivateAssetKind>()
  const failed = new Set<PrivateAssetKind>()
  const status = shallowRef<PrivateAssetStatus>({ attempted: [], failed: [] })
  const publish = (): void => {
    status.value = {
      attempted: KIND_ORDER.filter((kind) => attempted.has(kind)),
      failed: KIND_ORDER.filter((kind) => failed.has(kind)),
    }
  }
  return {
    status,
    markAttempted: (kind) => {
      if (attempted.has(kind)) return
      attempted.add(kind)
      publish()
    },
    markFailed: (kind) => {
      if (attempted.has(kind) && failed.has(kind)) return
      attempted.add(kind)
      failed.add(kind)
      publish()
    },
  }
}
