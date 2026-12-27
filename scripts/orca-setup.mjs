import { createHash } from 'node:crypto';
import { existsSync, writeFileSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { platform, arch } from 'node:os';
import { join, resolve } from 'node:path';

const wtPath = resolve(process.env.ORCA_WORKTREE_PATH || process.cwd());
const hash = createHash('sha256').update(wtPath.toLowerCase()).digest();
const offset = hash.readUInt16BE(0) % 500;

writeFileSync(
  join(wtPath, '.env.worktree'),
  [
    `PORT=${3000 + offset}`,
    `API_PORT=${8000 + offset}`,
    `WORKER_PORT=${9000 + offset}`,
    `HOST_OS=${platform()}`,
    `HOST_ARCH=${arch()}`,
  ].join('\n') + '\n',
  'utf8',
);

if (!existsSync(join(wtPath, '.env'))) {
  console.warn('[orca-setup] 未检测到 .env（仓内存在 .env.example，如需本机变量请配置 .worktreeinclude）');
}

const probes = [
  ['cargo', ['--version']],
  ['sccache', ['--version']],
  ['node', ['-v']],
  ['pnpm', ['-v']],
  ['uv', ['--version']],
  ...(platform() === 'darwin' ? [['xcodebuild', ['-version']]] : []),
];

const available = probes
  .filter(([cmd, args]) => {
    const res = spawnSync(cmd, args, {
      stdio: 'ignore',
      shell: platform() === 'win32',
    });
    return res.status === 0;
  })
  .map(([cmd]) => cmd);

console.log(`[orca-setup] litmus ready (${platform()}/${arch()}), ports +${offset}`);
console.log(`[orca-setup] toolchains: ${available.join(', ') || 'none detected'}`);
console.log('[orca-setup] 按需懒加载：server/desktop/extension 独立隔离；Rust 保持各自 target/（勿共享 CARGO_TARGET_DIR）。');
