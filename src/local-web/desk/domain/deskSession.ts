/**
 * 播放台会话（D26 TP10 UI／TP11／D29）。
 *
 * 播放台只有一个组件（`ReplayDesk`），数据来源与资源上下文由会话决定：
 * - `server`：按 `replayId` 从服务器加载 dataset，资源按来源用官方或导入私有上下文；
 *   D29 起导入回放的包版本由列表字段 `package_assets_mode` 告知，不靠空目录猜。
 * - `local`：dataset 已在本地解码完成；v1 旧包资源用包内 object URL（零网络请求），
 *   v2 纯数据包没有内嵌资源，播放时只读取网站官方资源（只读 GET，不上传文件）。
 *
 * 会话由 App 持有并负责释放（`local.dispose()` 终止 worker、释放 object URL 与大对象）；
 * 播放台自身只读会话，不在卸载时释放，避免与 App 的所有权冲突。
 */

import type { PackageAssetsMode, ReplaySourceKind } from '../api/types'
import type { AssetResolver } from './assets/resolver'
import type { LocalAssetInventory } from './localAssetInventory'
import type { ReplayDataset } from './types'
import type { DecodedPackage } from './wbrpack/decode'
import type { PackageSchemaVersion } from './wbrpack/contract'

export interface ServerDeskSession {
  kind: 'server'
  replayId: string
  /** 游客单局访问凭证；只用于受限只读请求，绝不放入 URL。 */
  guestAnalysisId?: string
  /** 列表返回的来源标记；缺失（旧接口）时不显示来源标记，资源仍按官方上下文解析。 */
  sourceKind?: ReplaySourceKind
  /**
   * D29：后端列表给出的数据包资源模式（`server`／`embedded`／`unknown`）。
   * 缺失表示旧接口，资源上下文按 `sourceKind` 的旧行为回退。
   */
  packageAssetsMode?: PackageAssetsMode
  resolver: AssetResolver
}

export interface LocalDeskSession {
  kind: 'local'
  filename: string
  fileBytes: number
  /** 包合同版本：1 = 旧包（包内资源）；2 = 纯数据包（资源来自网站）。 */
  schemaVersion: PackageSchemaVersion
  packageId: string
  createdAt: string
  build: number
  dataset: ReplayDataset
  resolver: AssetResolver
  /**
   * 包内资源统计（按 key 前缀）。v1 用于本地文件说明的缺类降级文案；
   * v2 合同保证为空，说明文案改由 `schemaVersion` 分流，**不得**当作“资源缺失”。
   */
  assetInventory: LocalAssetInventory
  stats: DecodedPackage['stats']
  /** 释放 worker、object URL 与已解码大对象；幂等。 */
  dispose: () => void
}

/** 管理员标记的公开样例：只读 publication_id 读取，不暴露库内 replay_id 或分析凭证。 */
export interface PublicSampleDeskSession {
  kind: 'sample'
  publicationId: string
  sourceKind: ReplaySourceKind
  packageAssetsMode?: PackageAssetsMode
  resolver: AssetResolver
}

export type DeskSession = ServerDeskSession | LocalDeskSession | PublicSampleDeskSession
