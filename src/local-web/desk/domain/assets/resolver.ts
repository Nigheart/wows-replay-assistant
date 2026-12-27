/**
 * 资源解析上下文（D26 TP10 UI／TP11／D29）。
 *
 * 三种上下文**按 dataset 隔离**，禁止用一个可变的模块级全局根串扰：
 * - `official`：上传回放与 D29 v2 纯数据包的网站官方资源路由（沿用既有可用性探测与 DEV 预览桥）；
 * - `private`：导入回放包内私有资源（`/api/replays/{id}/assets/`），随播放台实例绑定 replayId；
 * - `local`：本地 v1 旧包的包内资源（object URL，零网络请求）。
 *
 * D29 的关键区分：v2 纯数据包与“v1 旧缺资源包”同为 `assets=[]`，但前者必须使用网站资源、
 * 后者必须保持包内缺失回退；因此上下文由包版本／列表 `package_assets_mode` 决定，
 * **绝不按资源数组是否为空推断**。
 *
 * 每个播放台实例通过 `provide(ASSET_RESOLVER_KEY, resolver)` 注入自己的解析器；
 * 组件用 `useAssetResolver()` 读取，未注入时回退官方解析器以保持既有行为。
 */

import { inject, type InjectionKey } from 'vue'

import type { PackageAssetsMode, ReplaySourceKind } from '../../api/types'
import type { PackageSchemaVersion } from '../wbrpack/contract'
import {
  assetFileSpec,
  planeTypeFileSpec,
  resolveLocalAsset,
  resolveLocalShipAsset,
  resolveLocalTerrain,
  resolvePlaneTypeAsset,
  shipClassFileSpec,
  terrainBasename,
  type IconKind,
} from '../localAssets'
import { createPrivateAssetStatus, type PrivateAssetStatusHandle } from '../privateAssetStatus'

export type AssetSourceKind = 'official' | 'private' | 'local'

/**
 * 运行时归一化后端 `package_assets_mode`。
 *
 * 只接受三个已知值；其它（含缺失、旧接口、异常字符串）一律返回 `undefined`，
 * 由调用方按旧行为回退，避免未知值被误当成 `server` 而静默切到官方资源。
 */
export function normalizePackageAssetsMode(value: unknown): PackageAssetsMode | undefined {
  return value === 'embedded' || value === 'server' || value === 'unknown' ? value : undefined
}

/**
 * 服务器回放的资源上下文选择（D29）。
 *
 * 只有明确的 `package_assets_mode='server'` 才切换网站官方资源；
 * 导入回放的 `embedded`／`unknown`／字段缺失都保持既有私有资源上下文，
 * 上传回放（无该字段）保持官方资源。`unknown` 不会被静默升级为 official。
 */
export function selectServerAssetContext(
  sourceKind: ReplaySourceKind | undefined,
  packageAssetsMode: PackageAssetsMode | undefined,
): 'official' | 'private' {
  if (packageAssetsMode === 'server') return 'official'
  return sourceKind === 'import' ? 'private' : 'official'
}

/**
 * 本地打开的包内资源上下文选择（D29）。
 *
 * v2 纯数据包没有内嵌图片，播放使用网站官方资源（只读 GET）；v1 旧包继续使用
 * 包内 object URL，不因资源缺失而请求官方资源补缺。
 */
export function selectLocalAssetContext(schemaVersion: PackageSchemaVersion): 'local' | 'official' {
  return schemaVersion === 2 ? 'official' : 'local'
}

export interface ResolvedAsset {
  src: string
  label: string
  official: boolean
}

export interface AssetResolver {
  readonly sourceKind: AssetSourceKind
  resolve: (kind: IconKind, name?: string, options?: { subribbon?: boolean }) => ResolvedAsset | undefined
  resolveShipClass: (shipClass?: string) => ResolvedAsset | undefined
  resolveTerrain: (mapName?: string) => string | undefined
  resolvePlaneType: (filename?: string) => ResolvedAsset | undefined
  /**
   * 仅导入包（private）上下文提供：包内资源可用性汇总（TP10.6）。
   *
   * official／local 不提供（`undefined`），调用方一律用可选链读取，
   * 保证既有上下文的资源与提示行为不变。
   */
  readonly privateAssets?: PrivateAssetStatusHandle
  /** 释放该上下文持有的资源（object URL 等）；服务端上下文为空操作。 */
  dispose: () => void
}

const NOOP_DISPOSE = (): void => undefined

/** 官方资源（上传回放）：行为与改造前逐项一致。 */
export const OFFICIAL_RESOLVER: AssetResolver = {
  sourceKind: 'official',
  resolve: (kind, name, options) => {
    const resolved = resolveLocalAsset(kind, name, options ?? {})
    return resolved ? { src: resolved.src, label: resolved.label, official: true } : undefined
  },
  resolveShipClass: (shipClass) => {
    const resolved = resolveLocalShipAsset(shipClass)
    return resolved ? { src: resolved.src, label: resolved.label, official: true } : undefined
  },
  resolveTerrain: (mapName) => resolveLocalTerrain(mapName),
  resolvePlaneType: (filename) => {
    const resolved = resolvePlaneTypeAsset(filename)
    return resolved ? { src: resolved.src, label: resolved.label, official: true } : undefined
  },
  dispose: NOOP_DISPOSE,
}

function privateAssetUrl(replayId: string, file: string): string {
  const path = file.split('/').map((segment) => encodeURIComponent(segment)).join('/')
  return `/api/replays/${encodeURIComponent(replayId)}/assets/${path}`
}

function publicSampleAssetUrl(publicationId: string, file: string): string {
  const path = file.split('/').map((segment) => encodeURIComponent(segment)).join('/')
  return `/api/public/sample/${encodeURIComponent(publicationId)}/assets/${path}`
}

/**
 * 导入回放的包内私有资源。
 *
 * 包内只收集白名单 PNG（底图／舰种图标／舰船剪影），不含 `ship-icons` 的 SVG，
 * 因此 `resolveShipClass` 恒为 `undefined`，舰标按既有自绘显示，**不发起 SVG 请求**。
 *
 * 仅使用包内路由：单张 PNG 缺失或被拒时由组件回退自绘并上报，**不请求全局官方资源**
 * 来补私有缺失。`privateAssets` 汇总实际读取结果，供界面说明来源与回退。
 */
export function createPrivateResolver(replayId: string): AssetResolver {
  const privateAssets = createPrivateAssetStatus()
  const wrap = (spec: { file: string; label: string } | undefined): ResolvedAsset | undefined =>
    spec ? { src: privateAssetUrl(replayId, spec.file), label: spec.label, official: true } : undefined
  return {
    sourceKind: 'private',
    resolve: (kind, name, options) => wrap(assetFileSpec(kind, name, options ?? {})),
    resolveShipClass: () => undefined,
    resolveTerrain: (mapName) => {
      const basename = terrainBasename(mapName)
      return basename ? privateAssetUrl(replayId, `terrain/${basename}.png`) : undefined
    },
    resolvePlaneType: (filename) => wrap(planeTypeFileSpec(filename)),
    privateAssets,
    dispose: NOOP_DISPOSE,
  }
}

/**
 * 管理员发布的导入战报：复用原包登记的白名单 PNG，但通过 publication_id 公共路由读取。
 * SVG 舰种标识继续走自绘，避免公开样例绕开接口限定而读取非 PNG 资源。
 */
export function createPublicSampleResolver(publicationId: string): AssetResolver {
  const wrap = (spec: { file: string; label: string } | undefined): ResolvedAsset | undefined => {
    if (!spec || !spec.file.toLowerCase().endsWith('.png')) return undefined
    return { src: publicSampleAssetUrl(publicationId, spec.file), label: spec.label, official: true }
  }
  return {
    sourceKind: 'private',
    resolve: (kind, name, options) => wrap(assetFileSpec(kind, name, options ?? {})),
    resolveShipClass: (shipClass) => wrap(shipClassFileSpec(shipClass)),
    resolveTerrain: (mapName) => {
      const basename = terrainBasename(mapName)
      return basename ? publicSampleAssetUrl(publicationId, `terrain/${basename}.png`) : undefined
    },
    resolvePlaneType: (filename) => wrap(planeTypeFileSpec(filename)),
    dispose: NOOP_DISPOSE,
  }
}

export interface LocalResolverOptions {
  /** 测试注入点：默认 `URL.createObjectURL`。 */
  createUrl?: (blob: Blob) => string
  /** 测试注入点：默认 `URL.revokeObjectURL`。 */
  revokeUrl?: (url: string) => void
}

/**
 * 本地包内资源：以 `key.toLowerCase()` 命中已校验资源，按需生成 object URL。
 *
 * 退出本地播放时必须调用 `dispose()` 释放全部 object URL；未命中的资源返回
 * `undefined`，由调用方回退自绘。
 */
export function createLocalResolver(
  assets: ReadonlyMap<string, Blob>,
  options: LocalResolverOptions = {},
): AssetResolver {
  const createUrl = options.createUrl ?? ((blob: Blob) => URL.createObjectURL(blob))
  const revokeUrl = options.revokeUrl ?? ((url: string) => URL.revokeObjectURL(url))
  const urls = new Map<string, string>()

  const urlFor = (file: string): string | undefined => {
    const key = file.toLowerCase()
    const existing = urls.get(key)
    if (existing) return existing
    const blob = assets.get(key)
    if (!blob) return undefined
    const url = createUrl(blob)
    urls.set(key, url)
    return url
  }
  const wrap = (spec: { file: string; label: string } | undefined): ResolvedAsset | undefined => {
    if (!spec) return undefined
    const src = urlFor(spec.file)
    return src ? { src, label: spec.label, official: true } : undefined
  }

  return {
    sourceKind: 'local',
    resolve: (kind, name, opts) => wrap(assetFileSpec(kind, name, opts ?? {})),
    // 包内不含 SVG 舰标：本地模式一律自绘，绝不发起网络请求。
    resolveShipClass: () => undefined,
    resolveTerrain: (mapName) => {
      const basename = terrainBasename(mapName)
      return basename ? urlFor(`terrain/${basename}.png`) : undefined
    },
    resolvePlaneType: (filename) => wrap(planeTypeFileSpec(filename)),
    dispose: () => {
      for (const url of urls.values()) revokeUrl(url)
      urls.clear()
    },
  }
}

export const ASSET_RESOLVER_KEY: InjectionKey<AssetResolver> = Symbol('wbr-asset-resolver')

/** 读取当前播放台实例的资源解析器；未注入时回退官方解析器（保持既有行为）。 */
export function useAssetResolver(): AssetResolver {
  return inject(ASSET_RESOLVER_KEY, OFFICIAL_RESOLVER)
}
