#!/usr/bin/env node
// RShell 文档/需求追踪校验脚本
// 运行：node scripts/check-traceability.mjs
// 校验范围：
//   1. REQUIREMENTS.md 与 00 追踪矩阵需求 ID 一一对应（84 条、无重复、格式正确）
//   2. 追踪矩阵每行具备 5 列（需求/摘要/设计/验证/里程碑），设计与验证列非空且无占位符
//   3. 全部需求 ID 至少被 docs/design/01..12 中的设计文档提及，且每份设计文档有父文档链接
//   4. 全部 Markdown 相对链接指向存在的文件；根 DESIGN.md 索引全部子设计文档
//   5. 旧操作名/旧字段/旧链接/旧路径扫描（历史说明行除外）

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const CATS = ['GEN', 'CLI', 'OBS', 'SRV', 'AUTH', 'TERM', 'GUI', 'SFTP', 'KEY', 'TOOL', 'NFR'];
const EXPECTED_REQ_COUNT = 84;
const ID_SOURCE = `(?:${CATS.join('|')})-\\d{2}`;
const ID_LINE_RE = new RegExp(`^\\|\\s*(${ID_SOURCE})\\s*\\|`);
const ID_GLOBAL_RE = new RegExp(`\\b${ID_SOURCE}\\b`, 'g');

const errors = [];
const warnings = [];
const checks = [];

const rel = (p) => path.relative(ROOT, p).replaceAll('\\', '/');
const read = (p) => fs.readFileSync(path.join(ROOT, p), 'utf8');
const fail = (msg) => errors.push(msg);
const pass = (msg, detail = '') => checks.push(detail ? `${msg}（${detail}）` : msg);

function walk(dir) {
  const out = [];
  for (const entry of fs.readdirSync(path.join(ROOT, dir), { withFileTypes: true })) {
    if (['.git', 'node_modules', 'target', 'dist', '.pi'].includes(entry.name)) continue;
    const p = path.posix.join(dir, entry.name);
    if (entry.isDirectory()) out.push(...walk(p));
    else out.push(p);
  }
  return out;
}

function stripFences(text) {
  return text.replace(/```[\s\S]*?```/g, (m) => m.replace(/[^\n]/g, ' '));
}

function parseTableRows(text, lineRegex) {
  const rows = [];
  for (const line of text.split(/\r?\n/)) {
    const m = line.match(lineRegex);
    if (!m) continue;
    const cells = line.trim().split('|').slice(1, -1).map((c) => c.trim());
    rows.push({ id: m[1], cells, line });
  }
  return rows;
}

// ---------- 1. 需求基线 ----------
const REQ_PATH = 'docs/REQUIREMENTS.md';
const TRACE_PATH = 'docs/design/00-requirements-traceability.md';
const reqText = read(REQ_PATH);
const traceText = read(TRACE_PATH);

const reqRows = parseTableRows(reqText, ID_LINE_RE);
const reqIds = reqRows.map((r) => r.id);
const reqIdSet = new Set(reqIds);
const reqCounts = {};
for (const id of reqIds) {
  const cat = id.split('-')[0];
  reqCounts[cat] = (reqCounts[cat] ?? 0) + 1;
}
if (reqIds.length !== reqIdSet.size) {
  const dup = reqIds.filter((id, i) => reqIds.indexOf(id) !== i);
  fail(`REQUIREMENTS.md 存在重复需求 ID：${[...new Set(dup)].join('、')}`);
}
if (reqIds.length !== EXPECTED_REQ_COUNT) {
  fail(`REQUIREMENTS.md 需求条数应为 ${EXPECTED_REQ_COUNT}，实际 ${reqIds.length}`);
} else {
  pass('需求基线条数', `${reqIds.length} 条，12 类：${CATS.map((c) => `${c} ${reqCounts[c] ?? 0}`).join(' / ')}`);
}
for (const row of reqRows) {
  if (row.cells.length !== 3 || !row.cells[1] || !row.cells[2]) {
    fail(`REQUIREMENTS.md ${row.id} 表格列不完整（应为 编号/描述验收/里程碑 3 列）`);
  }
}

// ---------- 2. 追踪矩阵 ----------
const traceRows = parseTableRows(traceText, ID_LINE_RE);
const traceIds = traceRows.map((r) => r.id);
const traceIdSet = new Set(traceIds);
if (traceIds.length !== traceIdSet.size) {
  const dup = traceIds.filter((id, i) => traceIds.indexOf(id) !== i);
  fail(`追踪矩阵存在重复需求 ID：${[...new Set(dup)].join('、')}`);
}
const missingInTrace = reqIds.filter((id) => !traceIdSet.has(id));
const extraInTrace = traceIds.filter((id) => !reqIdSet.has(id));
if (missingInTrace.length) fail(`追踪矩阵缺失需求：${missingInTrace.join('、')}`);
if (extraInTrace.length) fail(`追踪矩阵存在未知需求：${extraInTrace.join('、')}`);
if (!missingInTrace.length && !extraInTrace.length && traceIds.length === reqIds.length) {
  pass('需求 ID 一一对应', `REQUIREMENTS ${reqIds.length} = 追踪矩阵 ${traceIds.length}`);
}

const PLACEHOLDER_RE = /^(—|-+|待补|待续|TODO|TBD|N\/A|无)$/i;
for (const row of traceRows) {
  const { id, cells } = row;
  if (cells.length !== 5) {
    fail(`追踪矩阵 ${id} 应有 5 列（需求/摘要/设计/验证/里程碑），实际 ${cells.length} 列`);
    continue;
  }
  const [, summary, design, verify, milestone] = cells;
  for (const [name, value] of [['摘要', summary], ['设计', design], ['验证', verify], ['里程碑', milestone]]) {
    if (!value || PLACEHOLDER_RE.test(value) || /待补充|待填写|TODO/.test(value)) {
      fail(`追踪矩阵 ${id} 的「${name}」列为空或占位符`);
    }
  }
  if (design && !/§/.test(design)) {
    fail(`追踪矩阵 ${id} 的「设计」列未指向具体章节（需包含 §）`);
  }
  if (verify && !/(UT-|IT-|PERF-|SOAK-|SEC|COMPAT|MANUAL|12 §|check-traceability|CI|代码审查)/.test(verify)) {
    fail(`追踪矩阵 ${id} 的「验证」列未给出测试套件/验收入口`);
  }
}

// 总述计数表：确认每类需求数与需求基线一致
for (const cat of CATS) {
  const m = traceText.match(new RegExp(`\\|\\s*${cat}（[^|]+\\|\\s*(\\d+)\\s*\\|\\s*(\\d+)\\s*\\|\\s*(\\d+)\\s*\\|`));
  if (!m) {
    fail(`追踪矩阵总述表缺少 ${cat} 类别行`);
    continue;
  }
  const [, total, design, verify] = m.map(Number);
  if (total !== reqCounts[cat]) fail(`追踪矩阵总述表 ${cat} 需求数 ${total} ≠ REQUIREMENTS 的 ${reqCounts[cat]}`);
  if (design !== total || verify !== total) fail(`追踪矩阵总述表 ${cat} 覆盖数不完整（设计 ${design}/验证 ${verify} ≠ ${total}）`);
}
if (errors.length === 0) pass('追踪矩阵行完整性与总述计数', `${reqIds.length} 行 5 列，设计与验证入口齐全`);

// ---------- 3. 设计文档覆盖与双向导航 ----------
const designDocs = fs.readdirSync(path.join(ROOT, 'docs/design')).filter((f) => f.endsWith('.md')).sort();
const moduleDocs = designDocs.filter((f) => !f.startsWith('00-'));
const expectedDesign = [
  '00-requirements-traceability.md',
  '01-architecture-and-daemon.md',
  '02-ipc-protocol-and-security.md',
  '03-ssh-transport-auth-hostkeys.md',
  '04-session-engine.md',
  '05-agent-cli.md',
  '06-agent-observer-window.md',
  '07-terminal-and-rendering.md',
  '08-gui-shell-and-profiles.md',
  '09-sftp.md',
  '10-profiles-keys-credentials-lock.md',
  '11-terminal-tools.md',
  '12-packaging-nfr-testing.md',
];
for (const f of expectedDesign) {
  if (!designDocs.includes(f)) fail(`缺少设计文档 docs/design/${f}`);
}
const rootDesign = read('DESIGN.md');
for (const f of designDocs) {
  if (!rootDesign.includes(`docs/design/${f}`)) fail(`根 DESIGN.md 导航缺少 docs/design/${f}`);
}
for (const f of designDocs) {
  const text = read(`docs/design/${f}`);
  if (!text.includes('](../../DESIGN.md)')) fail(`docs/design/${f} 缺少指向父文档 ../../DESIGN.md 的反向链接`);
}
const designText = moduleDocs.map((f) => read(`docs/design/${f}`)).join('\n');
const mentioned = new Set(designText.match(ID_GLOBAL_RE) ?? []);
const notInDesign = reqIds.filter((id) => !mentioned.has(id));
if (notInDesign.length) {
  fail(`以下需求未被 docs/design/01..12 任一设计文档提及：${notInDesign.join('、')}`);
} else {
  pass('设计文档覆盖需求', `${moduleDocs.length} 份功能设计文档覆盖全部 ${reqIds.length} 个需求 ID`);
}
pass('双向导航', '根 DESIGN.md 索引 00–12；各子文档含父文档链接');

// ---------- 4. Markdown 相对链接 ----------
const mdFiles = walk('.').filter((f) => f.endsWith('.md'));
const LINK_RE = /!?\[[^\]]*\]\(([^)]+)\)/g;
let linkCount = 0;
for (const file of mdFiles) {
  const text = stripFences(fs.readFileSync(path.join(ROOT, file), 'utf8'));
  for (const m of text.matchAll(LINK_RE)) {
    let target = m[1].trim();
    if (target.startsWith('<') && target.endsWith('>')) target = target.slice(1, -1);
    target = target.replace(/\s+["'][^"']*["']\s*$/, '').trim();
    if (!target || target.startsWith('#') || /^[a-z][a-z0-9+.-]*:/i.test(target)) continue;
    const clean = decodeURIComponent(target.split('#')[0].split('?')[0]);
    if (!clean) continue;
    linkCount += 1;
    const resolved = clean.startsWith('/')
      ? path.join(ROOT, clean.slice(1))
      : path.resolve(path.dirname(path.join(ROOT, file)), clean);
    if (!fs.existsSync(resolved)) {
      fail(`坏链接：${rel(path.join(ROOT, file))} → ${m[1]}`);
    }
  }
}
if (errors.length === 0) pass('Markdown 相对链接', `${mdFiles.length} 个文档、${linkCount} 条相对链接全部有效`);

// ---------- 5. 旧命名/旧路径扫描 ----------
const LEGACY = [
  ['flow_id', /\bflow_id\b/i],
  ['credentials.set', /\bcredentials\.set\b/i],
  ['observer.window_*', /\bobserver\.window_\w*/i],
  ['ui.ensure_observer', /\bui\.ensure_observer\b/i],
  ['ui.register_windows', /\bui\.register_windows\b/i],
  ['旧链接 08-gui-shell-tabs.md', /08-gui-shell-tabs\.md/i],
  ['旧链接 12-nfr-packaging-testing.md', /12-nfr-packaging-testing\.md/i],
  ['旧路径 %APPDATA%', /%APPDATA%/i],
  ['auth.expired', /\bauth\.expired\b/i],
  ['hostkey.changed', /\bhostkey\.changed\b/i],
  ['旧操作 forward.start/stop/status', /\bforward\.(?:start|stop|status)\b/i],
  ['旧操作 sftp.list', /\bsftp\.list\b(?!_)/i],
  ['工具操作 tools.*', /`tools\.[a-z_]+\b/i],
];
const ALLOW_LINE_RE = /(旧名|旧文档|不得复活|已统一|踩坑|不另发|不另设|禁止|不得使用|不得出现|不再使用)/;
let legacyHits = 0;
for (const file of mdFiles) {
  const lines = stripFences(fs.readFileSync(path.join(ROOT, file), 'utf8')).split(/\r?\n/);
  lines.forEach((line, idx) => {
    if (ALLOW_LINE_RE.test(line)) return;
    for (const [name, re] of LEGACY) {
      if (re.test(line)) {
        legacyHits += 1;
        fail(`旧命名/路径残留 [${name}]：${file}:${idx + 1}: ${line.trim().slice(0, 140)}`);
      }
    }
  });
}
if (legacyHits === 0) pass('旧命名/旧路径扫描', '未发现禁止的旧操作名/旧字段/旧链接/旧路径');

// ---------- 结果输出 ----------
console.log('RShell 文档/需求追踪校验');
console.log('='.repeat(60));
for (const c of checks) console.log(`✓ ${c}`);
for (const w of warnings) console.log(`! ${w}`);
if (errors.length) {
  console.error(`\n✗ 校验失败：${errors.length} 项问题`);
  for (const e of errors) console.error(`  - ${e}`);
  process.exit(1);
}
if (warnings.length) {
  console.log(`\n通过（${warnings.length} 条警告）`);
} else {
  console.log(`\n全部通过：需求 ${reqIds.length}/${reqIds.length}，追踪矩阵 ${traceRows.length}/${reqIds.length}，${mdFiles.length} 个文档，${linkCount} 条链接`);
}
