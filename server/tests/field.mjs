// 知识场壳（server/web/field.html）里的纯函数：不起浏览器，直接把函数源码抠出来在 vm 里跑。
// 跑法：node --test server/tests/field.mjs
import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import vm from 'node:vm';

const html = fs.readFileSync(new URL('../web/field.html', import.meta.url), 'utf8');

test('知识场主脚本可完整解析', () => {
  // 主脚本是最后一个带 data-cfasync 的 <script>（<head> 里那段「主题与桌面标记」也带同一个免优化标记）
  const all = [...html.matchAll(/<script data-cfasync="false">([\s\S]*?)<\/script>/g)];
  assert.ok(all.length, '找不到知识场主脚本');
  const m = all[all.length - 1];
  assert.doesNotThrow(() => new vm.Script(m[1]));
});

/** 取顶层 `function name(` 的源码：函数体都缩进，到第一处顶格的 `}` 为止（一行写完的函数到行尾）。 */
function fn(name) {
  const start = html.indexOf('\nfunction ' + name + '(') + 1;
  assert.ok(start > 0, `找不到函数 ${name}`);
  const lineEnd = html.indexOf('\n', start);
  const first = html.slice(start, lineEnd);
  if (first.trimEnd().endsWith('}') && !first.trimEnd().endsWith('{')) {
    const opens = (first.match(/{/g) || []).length, closes = (first.match(/}/g) || []).length;
    if (opens === closes) return first;
  }
  const end = html.indexOf('\n}', start);
  return html.slice(start, end + 2);
}
function ctx(names, extra = '') {
  const c = vm.createContext({ esc: s => String(s).replace(/[&<>"]/g, ch => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[ch]) });
  vm.runInContext(extra + names.map(fn).join('\n'), c);
  return c;
}

test('intentOf：问、找、记、令、收、办、标', () => {
  const c = ctx(['intentOf'], "const AGENT_RE = /^(!|！|帮我|请帮我|请你|替我|让它|给我|帮忙)\\s*/;");
  const v = s => vm.runInContext(`intentOf(${JSON.stringify(s)})`, c);
  assert.equal(v('冲突的时候怎么处理？'), '问');
  assert.equal(v('同步 冲突'), '找');
  assert.equal(v('+ 刚想到的'), '记');
  assert.equal(v('/整理'), '令');
  assert.equal(v('https://example.com/a'), '收');
  assert.equal(v('帮我整理周报'), '办');
  assert.equal(v('#工作'), '标');
});

test('sectionsOf：按二级标题切节，没有小标题就按段落凑', () => {
  const c = ctx(['sectionsOf']);
  const s = vm.runInContext(`sectionsOf(${JSON.stringify('---\ntags: [a]\n---\n# 标题\n\n## 第一节\n\n' + '内容很长。'.repeat(10) + '\n\n## 第二节\n\n' + '另一段内容。'.repeat(10) + '\n\n```\n## 代码里的不算\n```\n')}, '标题')`, c);
  assert.equal(s.map(x => x.h).join('|'), '第一节|第二节');
  const p = vm.runInContext(`sectionsOf(${JSON.stringify('# 短文\n\n' + ('一句话。'.repeat(60) + '\n\n').repeat(4))}, '短文')`, c);
  assert.ok(p.length >= 2 && p[0].h.startsWith('短文（1）'));
});

test('addTags 与 setFm：只动 frontmatter，不碰正文', () => {
  const c = ctx(['addTags', 'setFm', 'setH1']);
  const r = (code) => vm.runInContext(code, c);
  assert.equal(r(`addTags('# 题\\n正文', ['甲'])`), '---\ntags: [甲]\n---\n# 题\n正文');
  assert.equal(r(`addTags('---\\ntags: [甲]\\n---\\n# 题', ['乙', '甲'])`), '---\ntags: [甲, 乙]\n---\n# 题');
  assert.equal(r(`setFm('---\\nstatus: x\\n---\\n正文', 'status', '待复核')`), '---\nstatus: 待复核\n---\n正文');
  assert.equal(r(`setH1('---\\na: 1\\n---\\n# 旧\\n正文', '新')`), '---\na: 1\n---\n# 新\n正文');
  assert.equal(r(`setH1('没有标题', '新')`), '# 新\n\n没有标题');
});

test('lineDiff：删的划掉、加的标出、长段不变的折叠', () => {
  const c = ctx(['lineDiff']);
  const a = ['# 题', ...Array.from({ length: 8 }, (_, i) => '不变 ' + i), '旧的一行'].join('\n');
  const b = ['# 题', ...Array.from({ length: 8 }, (_, i) => '不变 ' + i), '新的一行'].join('\n');
  const out = vm.runInContext(`lineDiff(${JSON.stringify(a)}, ${JSON.stringify(b)})`, c);
  assert.match(out, /<div class="dd">旧的一行<\/div>/);
  assert.match(out, /<div class="da">新的一行<\/div>/);
  assert.match(out, /行没变/);
});

test('shortLabel：场上的标签只留主干', () => {
  const c = ctx(['shortLabel']);
  const v = s => vm.runInContext(`shortLabel(${JSON.stringify(s)})`, c);
  assert.equal(v('ADR-0002 — 文件为内容真相，op-log 为并发真相'), 'ADR-0002 文件为内容真相');
  assert.equal(v('发布流程（新版）'), '发布流程');
  assert.ok(v('一'.repeat(40)).endsWith('…'));
});

test('uploadPct：上传进度可读，未知总量时显示已传大小', () => {
  const c = ctx(['uploadPct']);
  assert.equal(vm.runInContext('uploadPct(0.426, 426)', c), '已上传 43%');
  assert.equal(vm.runInContext('uploadPct(null, 1572864)', c), '已上传 1.5 MB');
});

test('processingPayload：按后端约定序列化来源与加工参数', () => {
  const c = ctx(['processingPayload']);
  const one = JSON.parse(vm.runInContext(`JSON.stringify(processingPayload('url', ' https://example.com/v ', [], ' 演示 ', {
    genre:'tutorial', language:'zh', theme:'给新手', article:true, slides:true,
    script:false, storyboard:true, html_animation:false, frames:'16'
  }))`, c));
  assert.deepEqual(one, {
    source_kind:'url', source:'https://example.com/v', title:'演示',
    options:{genre:'tutorial', language:'zh', theme:'给新手', article:true, slides:true, script:false, storyboard:true, html_animation:false, frames:16}
  });
  const many = JSON.parse(vm.runInContext(`JSON.stringify(processingPayload('selection', '', [' Notes/A.md ', '', 'Notes/B.md'], '', {article:true, frames:999}))`, c));
  assert.deepEqual(many.sources, ['Notes/A.md', 'Notes/B.md']);
  assert.equal(many.options.frames, 120);
  assert.ok(!('source' in many) && !('title' in many));
});

test('processingEntry：/加工入口优先识别 URL、选区与当前文档', () => {
  const c = ctx(['processingEntry']);
  const run = (input, doc, selected) => JSON.parse(vm.runInContext(`JSON.stringify(processingEntry(${JSON.stringify(input)}, ${JSON.stringify(doc)}, ${JSON.stringify(selected)}))`, c));
  assert.deepEqual(run('https://youtu.be/demo', 'Notes/A.md', ['Notes/B.md']), {source_kind:'url', source:'https://youtu.be/demo'});
  assert.deepEqual(run('做成课程', 'Notes/A.md', ['Notes/B.md', 'Notes/C.md']), {source_kind:'selection', sources:['Notes/B.md', 'Notes/C.md'], theme:'做成课程'});
  assert.deepEqual(run('', 'Notes/A.md', []), {source_kind:'doc', source:'Notes/A.md', theme:''});
  assert.match(html, /\['\/加工'/);
  assert.match(html, /用 ConFlow 加工/);
});

test('mergeFileResults：文件名精确匹配优先，并合并全文结果', () => {
  const c = ctx(['fileName', 'mergeFileResults']);
  const out = JSON.parse(vm.runInContext(`JSON.stringify(mergeFileResults(
    [{path:'Notes/项目计划.md', title:'项目计划', kind:'doc'}],
    [{path:'Notes/旧项目.md', title:'旧项目', kind:'doc', rank:0.1}, {path:'Notes/项目计划.md', title:'项目计划', kind:'doc', rank:0.2}],
    '项目计划'
  ))`, c));
  assert.equal(out.length, 2);
  assert.equal(out[0].path, 'Notes/项目计划.md');
  assert.equal(out[0].exact, 4);
});

test('merge3：不重叠的改动都留下，撞在一处的两边都留并标出', () => {
  const c = ctx(['lineHunks', 'merge3']);
  const m = (b, x, y, w) => JSON.parse(vm.runInContext(`JSON.stringify(merge3(${JSON.stringify(b)}, ${JSON.stringify(x)}, ${JSON.stringify(y)}, ${JSON.stringify(w || '')}))`, c));
  const base = 'a\nb\nc\nd\ne';
  assert.deepEqual(m(base, 'a\nB\nc\nd\ne', 'a\nb\nc\nD\ne'), { text: 'a\nB\nc\nD\ne', conflicts: 0 });
  assert.deepEqual(m(base, 'a\nb\nc\nd\ne\nmine', 'top\na\nb\nc\nd\ne'), { text: 'top\na\nb\nc\nd\ne\nmine', conflicts: 0 });
  assert.deepEqual(m(base, 'a\nc\nd\ne', 'a\nb\nc\nd'), { text: 'a\nc\nd', conflicts: 0 });
  const x = m(base, 'a\nX\nc\nd\ne', 'a\nY\nc\nd\ne', '小明');
  assert.equal(x.conflicts, 1);
  assert.ok(x.text.includes('X') && x.text.includes('Y') && x.text.includes('小明的'), x.text);
  assert.deepEqual(m(base, base + '\nsame', base + '\nsame'), { text: base + '\nsame', conflicts: 0 });
});

test('autoTags：写下的 #标签优先，否则匹配库里用过的标签词，都未命中则兜底随手记与当月标签', () => {
  const c = ctx(['tagHit', 'autoTags'], "const order=[{g:['AI','知识管理']},{g:['写作']}];");
  const v = t => JSON.parse(vm.runInContext('JSON.stringify(autoTags(' + JSON.stringify(t) + '))', c));
  const now = new Date();
  const fallback = ['随手记', `${now.getFullYear()}年${now.getMonth() + 1}月`];
  assert.deepEqual(v('随手记：今天用 #读书 的方法'), ['读书']);
  assert.deepEqual(v('AI 帮我整理知识管理'), ['AI', '知识管理']);
  assert.equal(vm.runInContext("tagHit('wait for it', 'AI')", c), false);
  assert.deepEqual(v('wait for it'), fallback);
  assert.deepEqual(v('完全无关的一句话'), fallback);
});
