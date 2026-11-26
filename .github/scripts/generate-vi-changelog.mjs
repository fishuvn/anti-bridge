#!/usr/bin/env node
/**
 * Zero-dependency Auto SemVer & Vietnamese Changelog Generator for AntiBridge Releases.
 */

import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const SCOPE_VI = {
  core: 'Lõi Rust Core',
  cli: 'CLI',
  gui: 'Giao diện Desktop (Tauri)',
  tray: 'Khay hệ thống / Menu Bar',
  bridge: 'Bridge Daemon',
  api: 'API & WebSocket',
  security: 'Bảo mật',
  ci: 'CI/CD',
  release: 'Phát hành',
  docs: 'Tài liệu',
  deps: 'Phụ thuộc',
};

const VERB_PREFIX_VI = [
  [/^initial(?:ize| commit)?\b/i, 'Khởi tạo'],
  [/^add(?:ed|ing|s)?\b/i, 'Thêm'],
  [/^implement(?:ed|ing|s)?\b/i, 'Triển khai'],
  [/^create(?:d|s)?\b/i, 'Tạo'],
  [/^build(?:ing|s)?\b/i, 'Xây dựng'],
  [/^rebuild(?:ing|s)?\b/i, 'Viết lại'],
  [/^fix(?:ed|es|ing)?\b/i, 'Sửa'],
  [/^resolve(?:d|s)?\b/i, 'Khắc phục'],
  [/^update(?:d|s)?\b/i, 'Cập nhật'],
  [/^upgrade(?:d|s)?\b/i, 'Nâng cấp'],
  [/^improve(?:d|s)?\b/i, 'Cải thiện'],
  [/^optimize(?:d|s)?\b/i, 'Tối ưu'],
  [/^refactor(?:ed|ing|s)?\b/i, 'Tái cấu trúc'],
  [/^remove(?:d|s)?\b/i, 'Xoá'],
  [/^support(?:ed|ing|s)?\b/i, 'Hỗ trợ'],
  [/^harden(?:ed|s)?\b/i, 'Tăng cường bảo mật'],
];

const VIETNAMESE_DIACRITIC_RE = /[ăâđêôơưáàảãạắằẳẵặấầẩẫậéèẻẽẹếềểễệíìỉĩịóòỏõọốồổỗộớờởỡợúùủũụứừửữựýỳỷỹỵ]/i;

function git(args) {
  try {
    return execFileSync('git', args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
  } catch {
    return '';
  }
}

export function parseSemver(tag) {
  const m = String(tag || '').trim().match(/^v?(\d+)\.(\d+)\.(\d+)$/);
  if (!m) return null;
  return { major: Number(m[1]), minor: Number(m[2]), patch: Number(m[3]) };
}

export function formatTag({ major, minor, patch }) {
  return `v${major}.${minor}.${patch}`;
}

export function parseCommit(raw) {
  const { hash, shortHash, author, date, subject, body } = raw;
  const cc = subject.match(/^([a-zA-Z]+)(?:\(([^)]+)\))?(!)?:\s*(.+)$/);
  const viOverrideMatch = body.match(/^\s*(?:Vi|Changelog-vi)\s*:\s*(.+)$/im);

  let type = 'other';
  let scope = null;
  let breaking = /BREAKING CHANGE:/i.test(body);
  let description = subject.trim();

  if (cc) {
    type = cc[1].toLowerCase();
    scope = cc[2] ? cc[2].trim().toLowerCase() : null;
    if (cc[3] === '!') breaking = true;
    description = cc[4].trim();
  }

  return {
    hash,
    shortHash,
    author,
    date,
    type,
    scope,
    breaking,
    description,
    viOverride: viOverrideMatch ? viOverrideMatch[1].trim() : null,
  };
}

function localizeDescriptionVi(commit) {
  if (commit.viOverride) return commit.viOverride;
  const text = commit.description;
  if (VIETNAMESE_DIACRITIC_RE.test(text)) {
    return text.charAt(0).toUpperCase() + text.slice(1);
  }
  for (const [pattern, viVerb] of VERB_PREFIX_VI) {
    if (pattern.test(text)) {
      return text.replace(pattern, viVerb);
    }
  }
  return text.charAt(0).toUpperCase() + text.slice(1);
}

function formatScopeVi(scope) {
  if (!scope) return '';
  const label = SCOPE_VI[scope] || scope.toUpperCase();
  return `**[${label}]** `;
}

export function computeNextVersion(prevTag, commits, bumpMode = 'auto') {
  const prev = parseSemver(prevTag);
  if (!prev) return { major: 1, minor: 0, patch: 0 };
  if (bumpMode === 'major') return { major: prev.major + 1, minor: 0, patch: 0 };
  if (bumpMode === 'minor') return { major: prev.major, minor: prev.minor + 1, patch: 0 };
  if (bumpMode === 'patch') return { major: prev.major, minor: prev.minor, patch: prev.patch + 1 };

  if (commits.some((c) => c.breaking)) return { major: prev.major + 1, minor: 0, patch: 0 };
  if (commits.some((c) => c.type === 'feat')) return { major: prev.major, minor: prev.minor + 1, patch: 0 };
  return { major: prev.major, minor: prev.minor, patch: prev.patch + 1 };
}

function getPreviousTag(explicitTag) {
  const tagsRaw = git(['tag', '--list', 'v*', '--sort=-v:refname']);
  const tags = tagsRaw ? tagsRaw.split('\n').map((t) => t.trim()).filter(Boolean) : [];
  for (const t of tags) {
    if (explicitTag && t === explicitTag) continue;
    if (parseSemver(t)) return t;
  }
  return '';
}

function collectCommits(prevTag) {
  const range = prevTag ? `${prevTag}..HEAD` : 'HEAD';
  const raw = git(['log', range, '--no-merges', '--format=%H%x1f%h%x1f%an%x1f%aI%x1f%s%x1f%b%x1e']);
  if (!raw) return [];
  return raw
    .split('\x1e')
    .map((entry) => entry.trim())
    .filter(Boolean)
    .map((entry) => {
      const [hash = '', shortHash = '', author = '', date = '', subject = '', body = ''] = entry.split('\x1f');
      return parseCommit({ hash, shortHash, author, date, subject, body });
    });
}

function formatVietnamDate(date = new Date()) {
  const fmt = new Intl.DateTimeFormat('vi-VN', {
    timeZone: 'Asia/Ho_Chi_Minh',
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    hour12: false,
  });
  return `${fmt.format(date)} (GMT+7)`;
}

export function renderVietnameseChangelog({ tag, prevTag, commits, repoSlug = '', headShort = '' }) {
  const groups = { breaking: [], feat: [], fix: [], perf: [], refactor: [], ops: [], other: [] };
  for (const c of commits) {
    if (c.breaking) groups.breaking.push(c);
    if (c.type === 'feat') groups.feat.push(c);
    else if (c.type === 'fix') groups.fix.push(c);
    else if (c.type === 'perf') groups.perf.push(c);
    else if (c.type === 'refactor' || c.type === 'style') groups.refactor.push(c);
    else if (['docs', 'ci', 'build', 'test', 'chore'].includes(c.type)) groups.ops.push(c);
    else groups.other.push(c);
  }

  const formatBullet = (c) => {
    const scope = formatScopeVi(c.scope);
    const desc = localizeDescriptionVi(c);
    const commitRef = repoSlug && c.hash
      ? `([\`${c.shortHash}\`](https://github.com/${repoSlug}/commit/${c.hash}))`
      : `(\`${c.shortHash}\`)`;
    return `- ${scope}${desc} ${commitRef}`;
  };

  const lines = [];
  lines.push(`# Bản phát hành AntiBridge ${tag}`);
  lines.push('');
  lines.push(`> Ngày phát hành: **${formatVietnamDate()}** · Tổng số thay đổi: **${commits.length} commit**${headShort ? ` · Mã commit: \`${headShort}\`` : ''}`);
  lines.push('');

  if (!prevTag) {
    lines.push('Bản phát hành đầu tiên của **AntiBridge (Rust + Tauri v2)** — cầu nối điều khiển từ xa đa nền tảng (**Windows / macOS / Linux**) cho Google Antigravity (`agy`) và ứng dụng [AntiRemote iOS](https://github.com/fishuvn/anti-ios).');
    lines.push('');
  }

  const sectionDefs = [
    ['## Thay đổi đột phá (Breaking Changes)', groups.breaking],
    ['## Tính năng mới', groups.feat],
    ['## Sửa lỗi', groups.fix],
    ['## Hiệu năng & Tối ưu', groups.perf],
    ['## Tái cấu trúc & Cải tiến mã nguồn', groups.refactor],
    ['## Tài liệu, Kiểm thử & CI/CD', groups.ops],
    ['## Thay đổi khác', groups.other],
  ];

  let any = false;
  for (const [heading, items] of sectionDefs) {
    if (items.length === 0) continue;
    any = true;
    lines.push(heading, '');
    for (const item of items) lines.push(formatBullet(item));
    lines.push('');
  }
  if (!any) {
    lines.push('## Cập nhật bảo trì', '', '- Đóng gói lại bản dựng Windows / macOS / Linux mới nhất.', '');
  }

  lines.push('## Gói tải xuống theo nền tảng & Hướng dẫn sử dụng');
  lines.push('');
  lines.push('- **Windows (`amd64` & `arm64`):** Tải bộ cài đặt GUI `.exe` (`windows-amd64-setup.exe` / `windows-arm64-setup.exe`, thu nhỏ xuống khay hệ thống Taskbar Tray) hoặc bản CLI độc lập `anti-bridge-cli-*-windows-{amd64,arm64}.zip`.');
  lines.push('- **macOS (`amd64` Intel & `arm64` Apple Silicon):** Tải gói GUI `.dmg` (`macos-amd64.dmg` / `macos-arm64.dmg`, chạy nền trên Menu Bar, tự ẩn Dock khi thu nhỏ) hoặc bản CLI `anti-bridge-cli-*-macos-{amd64,arm64}.tar.gz`.');
  lines.push('- **Linux (`amd64` & `arm64`):** Tải gói GUI `.deb` / `.AppImage` (`linux-amd64` / `linux-arm64`, hỗ trợ System Tray) hoặc bản CLI `anti-bridge-cli-*-linux-{amd64,arm64}.tar.gz`.');
  lines.push('- **Ghép nối iPhone:** Mở AntiBridge GUI (hoặc chạy `./anti-bridge --workspace <thư-mục>`), sau đó mở **AntiRemote iOS -> Cài đặt -> Pair Remote Machine via QR** để quét mã QR.');
  lines.push('- **Kiểm tra toàn vẹn tệp:** Đối chiếu mã băm trong tệp `SHA256SUMS.txt` đính kèm.');
  lines.push('');

  if (prevTag && repoSlug) {
    lines.push(`**So sánh toàn bộ thay đổi:** https://github.com/${repoSlug}/compare/${prevTag}...${tag}`);
    lines.push('');
  }

  return `${lines.join('\n').trim()}\n`;
}

function parseCliArgs(argv) {
  const opts = { tag: '', bump: 'auto', out: '', githubOutput: '', dryRun: false };
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    const next = argv[i + 1];
    if (a === '--tag' && next) { opts.tag = next; i += 1; }
    else if (a === '--bump' && next) { opts.bump = next; i += 1; }
    else if (a === '--out' && next) { opts.out = next; i += 1; }
    else if (a === '--github-output' && next) { opts.githubOutput = next; i += 1; }
    else if (a === '--dry-run') { opts.dryRun = true; }
  }
  return opts;
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const opts = parseCliArgs(process.argv.slice(2));
  const explicitTag = opts.tag.trim();
  const prevTag = getPreviousTag(explicitTag);
  const commits = collectCommits(prevTag);
  const headShort = git(['rev-parse', '--short', 'HEAD']);
  const resolvedTag = explicitTag || formatTag(computeNextVersion(prevTag, commits, opts.bump));
  const version = resolvedTag.replace(/^v/, '');
  const repoSlug = process.env.GITHUB_REPOSITORY || '';

  const markdown = renderVietnameseChangelog({ tag: resolvedTag, prevTag, commits, repoSlug, headShort });

  if (opts.out) {
    fs.mkdirSync(path.dirname(opts.out), { recursive: true });
    fs.writeFileSync(opts.out, markdown, 'utf8');
  }
  if (opts.githubOutput) {
    fs.appendFileSync(
      opts.githubOutput,
      `tag=${resolvedTag}\nversion=${version}\nprev_tag=${prevTag}\ncommit_count=${commits.length}\n`,
      'utf8'
    );
  }
  if (opts.dryRun || !opts.out) {
    process.stdout.write(markdown);
  }
}
