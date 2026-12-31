import assert from 'node:assert/strict'
import {replaySearch} from '../local-web/src/replaySearch.ts'

const catalog = {
  PFSB518: ['让·巴尔', 'Jean Bart'],
  PFSB599: ['让·巴尔B', 'Jean Bart B'],
  PJSD012: ['岛风', '島風', 'Shimakaze'],
}
const jb = {name:'让·巴尔',key:'PFSB518'}
const black = {name:'让·巴尔 (黑)',key:'PFSB599'}
for (const q of ['让·巴尔','让巴尔','让・巴 尔','让.巴-尔','JB','ｊＢ','Jean Bart','jeanbart','让巴尔 排位战','JB 大西洋']) {
  for (const s of [jb,black]) assert(replaySearch(q,catalog)(s,['排位战','大西洋']),q)
}
for (const q of ['黑让巴尔','让巴尔黑','让巴尔B','黑JB','JBB','JB B','Jean Bart B']) {
  assert(replaySearch(q,catalog)(black,[]),q)
  assert(!replaySearch(q,catalog)(jb,[]),q)
}
for (const q of ['岛风','島風','shimakaze']) assert(replaySearch(q,catalog)({name:'島風',key:'PJSD012'},[]))
for (const [name,q] of [['提尔皮茨B','北宅'],['克里斯托弗·哥伦布','克里哥伦布'],['得梅因','dm'],['奇尔沙治','7234'],['米诺陶','牛头人'],['Kléber','kleber'],['U-4501','u4501'],['黎塞留','法棍']]) {
  assert(replaySearch(q)({name},[]),q)
}
assert(!replaySearch('JB')({name:'大和'},['AJB_123']))
assert(!replaySearch('DM')({name:'大和'},['Admiral']))
assert(!replaySearch('JB 大西洋')(jb,['避风港']))
assert(!replaySearch('圣爹')({name:'圣路易斯',key:'PFSC109'},[]))
assert(replaySearch('alpha 备注')(undefined,['AL_PHA','回放备注']))
assert(replaySearch('')(undefined,[]))
console.log('search checks passed')
