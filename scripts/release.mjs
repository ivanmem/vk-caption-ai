#!/usr/bin/env node
/**
 * Выпуск релиза VK Caption AI.
 *
 * По умолчанию только показывает план. С `--yes` скрипт:
 *   поднимает версию в package.json и src-tauri/Cargo.toml, обновляет lock-файлы,
 *   прогоняет сборку и тесты, собирает установщик, переименовывает его в форму
 *   с точками, коммитит `release: <версия>`, ставит тег, пушит и создаёт
 *   GitHub Release.
 *
 * Примеры:
 *   npm run release -- --patch
 *   npm run release -- --minor --notes release-notes.md --yes
 */

import { execFileSync, execSync } from 'node:child_process';
import { copyFileSync, existsSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join, resolve } from 'node:path';
import process from 'node:process';

const PRODUCT = 'VK Caption AI';
const VERSION_FILES = [
  'package.json',
  'package-lock.json',
  'src-tauri/Cargo.toml',
  'src-tauri/Cargo.lock',
];
const ROOT = process.cwd();

class ReleaseError extends Error {}

function main() {
  const options = parseArgs(process.argv.slice(2));

  const current = readPackageVersion();
  const cargo = readCargoVersion();
  if (current !== cargo) {
    fail(`Версии расходятся: package.json ${current}, src-tauri/Cargo.toml ${cargo}. Сначала выровняйте их.`);
  }

  const next = options.version ?? bumpVersion(current, options.bump);
  if (!/^\d+\.\d+\.\d+$/.test(next)) {
    fail(`Версия должна быть в формате x.y.z: ${next}`);
  }
  if (compareVersions(next, current) <= 0) {
    fail(`Новая версия ${next} должна быть больше текущей ${current}.`);
  }

  if (options.notes && (!existsSync(options.notes) || statSync(options.notes).size === 0)) {
    fail(`Файл заметок не найден или пуст: ${options.notes}`);
  }

  printPlan(current, next, options);
  if (!options.yes) {
    console.log('\nЭто только план. Для выполнения добавьте --yes.');
    return;
  }

  const tools = checkPreconditions(next);
  runRelease(next, options, tools);
}

// ─────────────────────────── Аргументы ───────────────────────────

function parseArgs(args) {
  const options = { bump: 'patch', version: null, notes: null, yes: false, bumpGiven: false };

  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (arg === '--yes') {
      options.yes = true;
    } else if (arg === '--patch' || arg === '--minor' || arg === '--major') {
      if (options.version !== null || options.bumpGiven) {
        fail('Укажите что-то одно: --patch/--minor/--major или --version.');
      }
      options.bump = arg.slice(2);
      options.bumpGiven = true;
    } else if (arg === '--version') {
      if (options.bumpGiven) {
        fail('Укажите что-то одно: --patch/--minor/--major или --version.');
      }
      options.version = requiredValue(args, ++i, '--version');
    } else if (arg === '--notes') {
      options.notes = resolve(requiredValue(args, ++i, '--notes'));
    } else if (arg === '--help' || arg === '-h') {
      console.log('Использование: npm run release -- [--patch|--minor|--major|--version X.Y.Z] [--notes файл] [--yes]');
      process.exit(0);
    } else {
      fail(`Неизвестный аргумент: ${arg}`);
    }
  }

  return options;
}

function requiredValue(args, index, flag) {
  const value = args[index];
  if (!value || value.startsWith('--')) {
    fail(`Для ${flag} нужно значение.`);
  }

  return value;
}

// ─────────────────────────── Версии ───────────────────────────

function readPackageVersion() {
  return JSON.parse(readFileSync(join(ROOT, 'package.json'), 'utf8')).version;
}

function readCargoVersion() {
  const text = readFileSync(join(ROOT, 'src-tauri/Cargo.toml'), 'utf8');
  const match = text.match(/^\[package\][\s\S]*?^version\s*=\s*"([^"]+)"/m);
  if (!match) {
    fail('Не нашёл version в [package] файла src-tauri/Cargo.toml');
  }

  return match[1];
}

function bumpVersion(current, kind) {
  const [major, minor, patch] = current.split('.').map(Number);
  if (kind === 'major') {
    return `${major + 1}.0.0`;
  }
  if (kind === 'minor') {
    return `${major}.${minor + 1}.0`;
  }

  return `${major}.${minor}.${patch + 1}`;
}

/** Покомпонентное числовое сравнение: 0.8.10 больше 0.8.9, в отличие от строкового. */
function compareVersions(left, right) {
  const a = left.split('.').map(Number);
  const b = right.split('.').map(Number);
  for (let i = 0; i < 3; i++) {
    if (a[i] !== b[i]) {
      return a[i] - b[i];
    }
  }

  return 0;
}

function writeVersions(version) {
  const pkgPath = join(ROOT, 'package.json');
  const pkg = JSON.parse(readFileSync(pkgPath, 'utf8'));
  pkg.version = version;
  writeFileSync(pkgPath, `${JSON.stringify(pkg, null, 2)}\n`);

  const cargoPath = join(ROOT, 'src-tauri/Cargo.toml');
  const cargo = readFileSync(cargoPath, 'utf8');
  const updated = cargo.replace(
    /^(\[package\][\s\S]*?^version\s*=\s*")[^"]+(")/m,
    `$1${version}$2`,
  );
  if (updated === cargo) {
    fail('Не удалось записать версию в src-tauri/Cargo.toml');
  }
  writeFileSync(cargoPath, updated);
}

// ─────────────────────── Процесс и команды ───────────────────────

function printPlan(current, next, options) {
  const kind = options.version ? 'явно указана' : options.bump;
  console.log(`${PRODUCT}: релиз ${next} (${kind}; текущая ${current})`);
  console.log('Порядок:');
  console.log(`  1. поднять версию в package.json и src-tauri/Cargo.toml, npm install --package-lock-only`);
  console.log('  2. npm run build; cargo test (src-tauri)');
  console.log('  3. npm run tauri:build');
  console.log(`  4. переименовать установщик в ${assetName(next)}`);
  console.log(`  5. git commit "release: ${next}" и тег ${next}`);
  console.log(`  6. git push origin main и git push origin ${next}`);
  console.log(`  7. gh release create ${next} ${assetName(next)} --title "${PRODUCT} ${next}" ${options.notes ? `--notes-file "${options.notes}"` : '--generate-notes'}`);
}

function checkPreconditions(version) {
  step('Предусловия');

  if (git(['rev-parse', '--is-inside-work-tree']) !== 'true') {
    fail('Это не git-репозиторий.');
  }
  if (git(['branch', '--show-current']) !== 'main') {
    fail('Релиз выпускается только из ветки main.');
  }
  const dirty = git(['status', '--porcelain']);
  if (dirty) {
    fail(`Рабочее дерево не чистое:\n${dirty}`);
  }

  if (!gitOpt(['remote', 'get-url', 'origin'])) {
    fail('Не найден remote origin.');
  }

  run('git fetch --tags', { quiet: true });
  const head = git(['rev-parse', 'main']);
  const remote = gitOpt(['rev-parse', 'origin/main']);
  if (!remote || head !== remote) {
    fail('main расходится с origin/main: сначала сделайте push или pull.');
  }

  if (!gitOpt(['config', 'user.name']) || !gitOpt(['config', 'user.email'])) {
    fail('Не заданы git user.name / user.email.');
  }
  tryExec('gh auth status');

  if (hasLocalTag(version)) {
    fail(`Тег ${version} уже существует локально.`);
  }
  if (gitOpt(['ls-remote', '--tags', 'origin', `refs/tags/${version}`])) {
    fail(`Тег ${version} уже есть на origin.`);
  }

  findTool('npm');
  return { cargo: findTool('cargo') };
}

function runRelease(version, options, tools) {
  let stage = 'bump';

  try {
    step(`Версия ${version}`);
    writeVersions(version);
    run('npm install --package-lock-only');

    stage = 'checks';
    step('Проверки');
    run('npm run build');
    run(`${tools.cargo} test`, { cwd: join(ROOT, 'src-tauri') });

    stage = 'bundle';
    step('Сборка установщика');
    run('npm run tauri:build');

    stage = 'asset';
    step('Подготовка asset');
    const built = installerPath(version);
    if (!existsSync(built)) {
      fail(`Установщик не найден: ${built}`);
    }
    const asset = join(ROOT, 'src-tauri/target/release/bundle/nsis', assetName(version));
    copyFileSync(built, asset);
    console.log(`  ${asset}`);

    stage = 'precommit';
    step('Проверка дерева перед коммитом');
    // Только отслеживаемые файлы: target/ и dist/ - закономерный вывод сборки.
    // Путь из porcelain сравниваем точно: удаление или переименование версионного
    // файла тоже считается посторонним изменением.
    const unexpected = git(['status', '--porcelain', '--untracked-files=no'])
      .split('\n')
      .filter(Boolean)
      .filter((line) => {
        const status = line.slice(0, 2);
        const path = line.slice(3).split(' -> ').pop();

        return status.includes('D') || status.includes('R') || !VERSION_FILES.includes(path);
      });
    if (unexpected.length > 0) {
      fail(`Сборка изменила посторонние файлы, коммит остановлен:\n${unexpected.join('\n')}`);
    }

    stage = 'commit';
    step('Коммит и тег');
    run(`git add ${VERSION_FILES.join(' ')}`);
    run(`git commit -m "release: ${version}"`);
    run(`git tag ${version}`);

    stage = 'push';
    step('Push');
    run('git push origin main');
    run(`git push origin ${version}`);

    stage = 'release';
    step('GitHub Release');
    const notes = options.notes
      ? `--notes-file "${options.notes}"`
      : '--generate-notes';
    const url = capture(
      `gh release create ${version} "${asset}" --title "${PRODUCT} ${version}" ${notes}`,
    );
    console.log(url ? `Готово: ${url}` : `Готово: релиз ${version}`);
  } catch (error) {
    reportFailure(stage, version, error, options);
    process.exitCode = 1;
  }
}

function reportFailure(stage, version, error, options) {
  console.error(`\nОшибка на шаге «${stage}»: ${error.message ?? error}`);

  if (stage === 'bump' || stage === 'checks' || stage === 'bundle' || stage === 'asset' || stage === 'precommit') {
    try {
      git(['checkout', '--', ...VERSION_FILES]);
      console.error('Версии откатаны к прежним. Собранный установщик (если был) остался в target и проигнорирован git.');
    } catch (restoreError) {
      console.error(`Не удалось откатить версии: ${restoreError.message}`);
    }
    return;
  }

  if (stage === 'commit') {
    const lastSubject = gitOpt(['log', '-1', '--format=%s']);
    if (lastSubject !== `release: ${version}`) {
      console.error(
        `Коммит не создан. Версии остались в рабочем дереве: исправьте причину и запустите заново ` +
        `или откатите: git checkout -- ${VERSION_FILES.join(' ')}`,
      );
      return;
    }

    console.error(
      hasLocalTag(version)
        ? `Коммит и тег остались локально. Запушьте их: git push origin main ${version}`
        : `Коммит остался локально, тега нет. Поставьте его и запушьте: git tag ${version} && git push origin main ${version}`,
    );
    return;
  }

  if (stage === 'push') {
    console.error(
      `Тег уже локально. Повторите push: git push origin main ${version}. ` +
      `Если push отклонён (origin ушёл вперёд) - git pull --rebase и повторите.`,
    );
    return;
  }

  const asset = join(ROOT, 'src-tauri/target/release/bundle/nsis', assetName(version));
  const notes = options.notes ? `--notes-file "${options.notes}"` : '--generate-notes';
  console.error(
    `Проверьте релиз: gh release view ${version}. ` +
    `Если он уже создан - дозагрузите asset: gh release upload ${version} "${asset}" --clobber; ` +
    `иначе повторите: gh release create ${version} "${asset}" --title "${PRODUCT} ${version}" ${notes}`,
  );
}

// ─────────────────────────── Оболочка ───────────────────────────

function fail(message) {
  throw new ReleaseError(message);
}

function step(title) {
  console.log(`\n== ${title}`);
}

function run(command, options = {}) {
  if (!options.quiet) {
    console.log(`$ ${command}`);
  }
  execSync(command, {
    cwd: options.cwd ?? ROOT,
    stdio: options.quiet ? 'pipe' : 'inherit',
  });
}

function capture(command) {
  console.log(`$ ${command}`);
  return execSync(command, { cwd: ROOT, encoding: 'utf8' }).trim();
}

function tryExec(command) {
  try {
    execSync(command, { cwd: ROOT, stdio: 'pipe' });
  } catch {
    fail(`Команда не работает: ${command}`);
  }
}

function git(args) {
  // trimEnd, а не trim: у первой строки porcelain ведущий пробел - часть статуса
  return execFileSync('git', args, { cwd: ROOT, encoding: 'utf8' }).trimEnd();
}

/** git, ошибка которого - не исключение, а пустой результат (для проверок). */
function gitOpt(args) {
  try {
    return git(args);
  } catch {
    return '';
  }
}

function hasLocalTag(tag) {
  try {
    execFileSync('git', ['rev-parse', '-q', '--verify', `refs/tags/${tag}`], { cwd: ROOT, stdio: 'pipe' });
    return true;
  } catch {
    return false;
  }
}

/**
 * Ищет инструмент в PATH, а на Windows - ещё и в стандартном каталоге cargo.
 * Возвращает команду для запуска (имя или полный путь в кавычках).
 */
function findTool(name) {
  try {
    execSync(`${name} --version`, { cwd: ROOT, stdio: 'pipe' });
    return name;
  } catch {
    if (process.platform === 'win32' && name === 'cargo') {
      const cargo = join(homedir(), '.cargo', 'bin', 'cargo.exe');
      if (existsSync(cargo)) {
        return `"${cargo}"`;
      }
    }

    fail(`Не найден ${name}. Добавьте его в PATH и повторите.`);
  }
}

function installerPath(version) {
  return join(ROOT, 'src-tauri/target/release/bundle/nsis', `${PRODUCT}_${version}_x64-setup.exe`);
}

function assetName(version) {
  return `VK.Caption.AI_${version}_x64-setup.exe`;
}

try {
  main();
} catch (error) {
  if (error instanceof ReleaseError) {
    console.error(`\nОшибка: ${error.message}`);
    process.exitCode = 1;
  } else {
    throw error;
  }
}
