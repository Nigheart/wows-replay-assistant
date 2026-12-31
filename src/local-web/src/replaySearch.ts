// 查询词仅在本机展开。按舰名关联，避免不同涂装或历史编号丢失别称。
// 资料 https://wows.17173.com/content/10232019/193718816.shtml
// https://wows.17173.com/news/03172017/143256256_all.shtml
// https://www.reddit.com/r/WorldOfWarships/comments/1yly1uz/jean_bart/
// https://www.reddit.com/r/WorldOfWarships/comments/ezsekq
// https://moegirl.uk/战舰世界/梗
// https://wows.17173.com/content/07312022/091845173.shtml
// https://www.bilibili.com/video/BV1Xz4y127dH/
const aliases = new Map(Object.entries({
  让巴尔: ['jb', '让巴', 'rangbaer', '法棍'],
  得梅因: ['dm', '德梅因', '德爹', '得爹', '得梅鸡'],
  大选帝侯: ['gk', '大选帝候', 'h2016', '大猴'],
  米诺陶: ['米诺陶斯', '牛头人', 'ntr', '蜜桃', '雷达桃'],
  藏王: ['皂王', 'zao'],
  提尔皮茨: ['北宅', '提子'],
  莫洛托夫: ['鸡尾酒'],
  大和: ['压码头'],
  哈巴罗夫斯克: ['哈巴狗'],
  列克星敦: ['列太太'],
  中途岛: ['米德伟'],
  依阿华: ['衣阿华', '鸭滑', '压花'],
  科罗拉多: ['大峡谷'],
  新墨西哥: ['鸡肉卷'],
  埃塞克斯: ['饺子'],
  突击者: ['游骑兵', '偷鸡者'],
  巴尔的摩: ['爆地魔'],
  彭萨科拉: ['彭鸡', '脆脆', '彭脆脆'],
  亚特兰大: ['亚棍'],
  扶桑: ['违章建筑'],
  金刚: ['大傻'],
  爱宕: ['爱大狗', '大狗'],
  吹雪: ['吹包子'],
  睦月: ['睦夫人'],
  翔鹤: ['太太'],
  兴登堡: ['新灯泡', '灯泡'],
  希佩尔上将: ['希佩尔海军上将', '希薇儿'],
  俾斯麦: ['首相', '蛐蛐'],
  纽伦堡: ['扭轮爆'],
  厌战: ['老太婆', '老女士'],
  摩尔曼斯克: ['毛马哈'],
  福雷斯特谢尔曼: ['舍曼', '谢尔曼', '福里斯特舍曼', '馒头', '屑而慢'],
  奇尔沙治: ['7234', '基尔萨奇'],
  黎塞留: ['法棍', '黎姐'],
  塞瓦斯托波尔: ['毛格飞'],
  雷神: ['桑德尔', '火神'],
  莫斯科: ['莫斯爹'],
  斯摩棱斯克: ['sm棱斯克'],
  岛风: ['强而有力'],
  蒙大拿: ['拿拿酱'],
  白龙: ['白鸡'],
  出云: ['火烧云'],
  肥前: ['瘦后', '蒙大云'],
  特龙普: ['懂王', '川普'],
  猫鲨: ['猫砂'],
  企业: ['ttk'],
  腓特烈大帝: ['废特劣大弟'],
  博罗季诺: ['菠萝鸡'],
  贝尔法斯特: ['贝爷'],
  列宁: ['毛尔逊'],
  弗莱彻: ['弗斩仙'],
  克利夫兰: ['克爹'],
  最上: ['最爹'],
  新奥尔良: ['鸡腿堡'],
  古鹰: ['古巨鸡'],
}))

const shortAliases = new Set([...aliases.values()].flat().filter(a => /^[a-z]{2,3}$|^\d+$/.test(a)))
type Ship = {key?: string, name?: string}
type ShipTerms = {names: string[], nicknames: Set<string>}

function clean(text: string) {
  return text.normalize('NFKD').toLowerCase().replace(/[^\p{L}\p{N}]/gu, '')
}

function shipTerms(ship: Ship, catalog: Record<string,string[]>): ShipTerms {
  const labels = [ship.name || '', ...(catalog[ship.key || ''] || [])]
  const names = labels.map(clean).filter(Boolean)
  const black = labels.some(label => /[\u3400-\u9fff]\s*(?:B|[（(]?黑[）)]?)$/iu.test(label))
  const nicknames = new Set<string>()
  if (ship.key === 'PASC004') nicknames.add('圣爹')
  for (const name of [...names]) {
    const base = black ? name.replace(/[b黑]$/, '') : name
    const extra = aliases.get(base) || []
    for (const alias of extra) nicknames.add(alias)
    if (black) {
      names.push('黑'+base, base+'黑', base+'b')
      for (const alias of extra) {
        nicknames.add('黑'+alias)
        nicknames.add(alias+'黑')
        nicknames.add(alias+'b')
      }
    }
  }
  return {names, nicknames}
}

// 长中文舰名允许省略中间的音译字，例如「克里哥伦布」。短词仍按连续文字匹配。
function matchesShip(terms: ShipTerms, word: string) {
  if (terms.nicknames.has(word) || terms.names.some(name => name.includes(word))) return true
  if (!/^\p{Script=Han}{3,}$/u.test(word)) return false
  return terms.names.some(name => {
    let offset = 0
    for (const ch of word) {
      const index = name.indexOf(ch, offset)
      if (index < 0) return false
      offset = index + ch.length
    }
    return true
  })
}

export function replaySearch(query: string, catalog: Record<string,string[]> = {}) {
  const words = query.trim().split(/\s+/u).map(clean).filter(Boolean)
  const compact = words.join('')
  // B 是黑色版后缀，不能拆成任意字段中的一个字母。
  if (words.length > 1 && words.at(-1) === 'b') {
    words.pop()
    words[words.length - 1] += 'b'
  }
  const cache = new Map<string,ShipTerms>()
  return (ship: Ship | undefined, fields: unknown[]) => {
    if (!compact) return true
    const id = ship?.key || ship?.name || ''
    let terms = cache.get(id)
    if (!terms) {
      terms = shipTerms(ship || {}, catalog)
      cache.set(id, terms)
    }
    if (!shortAliases.has(compact) && matchesShip(terms, compact)) return true
    // 分隔各字段，避免舰名尾字和地图首字拼出不存在的词。
    const text = fields.map(value => clean(String(value ?? '')))
    return words.every(word => shortAliases.has(word)
      ? terms.nicknames.has(word) || text.includes(word)
      : text.some(field => field.includes(word)) || matchesShip(terms, word))
  }
}
