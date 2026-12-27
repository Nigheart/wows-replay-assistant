import { loadReplayDataset } from '../adapter'
import {
  createPublicSampleResolver,
  normalizePackageAssetsMode,
  OFFICIAL_RESOLVER,
  selectServerAssetContext,
} from '../assets/resolver'
import type { PublicSampleInfo } from '../../api/guestClient'
import type { PublicSampleDeskSession } from '../deskSession'
import type { ReplayDataset } from '../types'

/** 通过公开 publication_id 读取原 manifest/chunk，复用普通回放的校验与适配链。 */
export async function loadPublicSampleDataset(
  sample: PublicSampleInfo,
  onProgress?: Parameters<typeof loadReplayDataset>[1],
  onManifest?: Parameters<typeof loadReplayDataset>[2],
): Promise<ReplayDataset> {
  return loadReplayDataset(sample.publication_id, onProgress, onManifest, {
    publicSampleId: sample.publication_id,
  })
}

/** 资源上下文与同一局的普通服务器播放一致；导入包资产通过公开样例白名单代理读取。 */
export function createPublicSampleDeskSession(sample: PublicSampleInfo): PublicSampleDeskSession {
  const context = selectServerAssetContext(
    sample.source_kind,
    normalizePackageAssetsMode(sample.package_assets_mode),
  )
  return {
    kind: 'sample',
    publicationId: sample.publication_id,
    sourceKind: sample.source_kind,
    packageAssetsMode: normalizePackageAssetsMode(sample.package_assets_mode),
    resolver: context === 'private' ? createPublicSampleResolver(sample.publication_id) : OFFICIAL_RESOLVER,
  }
}

export const publicSampleDescription = {
  source: '管理员标记的一场公开战报',
  identityPolicy: '样例沿用原战报中的玩家昵称和对局内容，只读展示。',
} as const
