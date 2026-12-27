import type { MapDimensions, MinimapCodec, Point2D } from './types'

export interface ProjectionDefinition {
  name: string
  worldOrigin: string
  worldXAxis: string
  worldZAxis: string
  minimapCodec?: MinimapCodec
}

export interface NormalizedPoint {
  x: number
  y: number
}

const PROJECTION_NAME = 'world_xz_centered_to_minimap_v1'
const MINIMAP_CODEC_NAME = 'raw_11bit_to_world_bw_v1'
const MINIMAP_RAW_AXES = 'x_raw_to_world_x;y_raw_to_world_z'

export function isSupportedProjection(projection: ProjectionDefinition): boolean {
  const codec = projection.minimapCodec
  return projection.name === PROJECTION_NAME
    && projection.worldOrigin === 'map_center'
    && projection.worldXAxis === '+x_east'
    && projection.worldZAxis === '+z_north_minimap_y_inverted'
    && codec?.name === MINIMAP_CODEC_NAME
    && codec.rawBits === 11
    && codec.rawMin === 0
    && codec.rawMax === 2047
    && codec.rawToWorldExtentBigWorld === 5000
    && codec.rawToWorldOffsetBigWorld === -2500
    && codec.bigWorldUnitMeters === 30
    && codec.rawAxes === MINIMAP_RAW_AXES
}

function normalizedWorld(xMeters: number, zMeters: number, mapSizeMeters: number): NormalizedPoint | undefined {
  const x = 0.5 + xMeters / mapSizeMeters
  const y = 0.5 - zMeters / mapSizeMeters
  if (!Number.isFinite(x) || !Number.isFinite(y) || x < 0 || x > 1 || y < 0 || y > 1) return undefined
  return { x, y }
}

/** 两种数据坐标都先归一到世界米，再按 core 固定的地图中心投影。 */
export function projectPosition(
  position: Point2D,
  dimensions: MapDimensions,
  projection: ProjectionDefinition,
): NormalizedPoint | undefined {
  const mapSizeMeters = dimensions.spaceSizeMeters
  if (!isSupportedProjection(projection) || !mapSizeMeters || mapSizeMeters <= 0) return undefined

  if (position.source === 'world_m') return normalizedWorld(position.x, position.y, mapSizeMeters)
  const codec = projection.minimapCodec
  if (!codec || position.source !== 'minimap_11bit' || position.x < codec.rawMin || position.x > codec.rawMax || position.y < codec.rawMin || position.y > codec.rawMax) return undefined
  // 上游解码器把 (0, 0) 作为未初始化 sentinel；不得把它画成地图西南角。
  if (position.x === 0 && position.y === 0) return undefined

  const rawRange = codec.rawMax - codec.rawMin
  if (rawRange <= 0) return undefined
  const xBigWorld = (position.x - codec.rawMin) / rawRange * codec.rawToWorldExtentBigWorld + codec.rawToWorldOffsetBigWorld
  const zBigWorld = (position.y - codec.rawMin) / rawRange * codec.rawToWorldExtentBigWorld + codec.rawToWorldOffsetBigWorld
  return normalizedWorld(xBigWorld * codec.bigWorldUnitMeters, zBigWorld * codec.bigWorldUnitMeters, mapSizeMeters)
}
