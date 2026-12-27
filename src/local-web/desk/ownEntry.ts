/**
 * D30 TP19 R1：只在字典自身的键上取值。
 *
 * 直接 `map[key]` 会沿原型链命中 `constructor`／`toString`／`__proto__`／`valueOf`
 * 等继承成员，把它们当成「已知映射」返回（函数或对象），破坏
 * 「只认自身已知键、未知一律走可读兜底」的约定。展示层的所有「枚举值 → 中文词」
 * 映射都必须经过这里，返回值严格是字典值类型或 `undefined`。
 */
export function ownEntry<T>(
  map: Readonly<Record<string, T>>,
  key: string | undefined | null,
): T | undefined {
  if (typeof key !== 'string' || key.length === 0) return undefined
  return Object.prototype.hasOwnProperty.call(map, key) ? map[key] : undefined
}
