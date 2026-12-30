<img src="assets/icon.svg" width="64" height="64" alt="">

# Video editor

Видеоредактор для Reels, TikTok, Stories и Shorts с ИИ-агентом в боковой панели. Работает первая часть десктопа: монтаж, титры, субтитры, музыка, цвет, эффекты, переходы, история, экспорт и агент в чате (Claude Code или своя команда по ACP). Встроенный агент через OpenRouter, платная генерация с бюджетами и библиотека тоже написаны. Приложение для Android пока только открывает проект, сделанный на компьютере, и проигрывает его без звука.

## Запуск

Нужны Rust, `just`, clang, nasm, pkgconf, FFmpeg с заголовками, на Linux ещё wayland, libxkbcommon, fontconfig и alsa-lib. Для Claude Code в чате нужны он сам и Node.js.

```
just run
```

## AppImage для Linux

Команда `just package-linux <каталог>` требует Docker и собирает приложение и FFmpeg в Debian 12 с glibc 2.36. В каталоге появятся два файла: `video-editor-linux-x86_64.AppImage` (приложение с динамическими библиотеками и лицензиями) и архив `-sources.tar.gz` с исходниками кодеков и загрузчика AppImage.

Скачайте AppImage, разрешите запуск (`chmod +x video-editor-linux-x86_64.AppImage` или в свойствах файла) и откройте. Если нет FUSE, запускайте с ключом `--appimage-extract-and-run`. Ярлык в меню сделают Gear Lever или AppImageLauncher.

Для запуска нужны glibc 2.36 или новее, системные библиотеки ALSA, Fontconfig, Wayland и XKB, VA-API, libdrm, zlib, библиотеки C/C++ и рабочий графический сеанс с драйвером Vulkan. Точный список связанных системных библиотек лежит в `system-libraries.txt` внутри AppImage (`--appimage-extract` распакует его). Если библиотеки нет, запуск из терминала покажет её имя в ошибке `error while loading shared libraries`. Для программного H.264 достаточно библиотек из AppImage, установленный FFmpeg и аппаратный кодировщик не требуются.

Сборка пакетов с собственным FFmpeg для Windows ещё не настроена.

## Mac с Apple Silicon

Нужны macOS 14.2 или новее, полный Xcode из App Store (откройте его один раз; одних Command Line Tools мало), [Homebrew](https://brew.sh) и [Rust](https://rustup.rs) 1.100 или новее. В пути к папке проекта не должно быть пробелов.

```sh
DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer xcodebuild -downloadComponent MetalToolchain  # только Xcode 26 и новее
brew install just cmake meson ninja pkgconf librsvg
git clone --branch t3/macos-build https://github.com/alex-oleshkevich/video-editor.git
cd video-editor
just package-macos
open "target/macos/app/Video Editor.app"
```

Программа лежит в `target/macos/app/Video Editor.app`. Подписи Apple у неё нет, но собранная на этом же Mac она открывается двойным щелчком; если macOS всё же не пускает, нажмите «Всё равно открыть» в «Системные настройки → Конфиденциальность и безопасность».

Если сборка не прошла, пришлите `target/macos/build.log`; повторный `just package-macos` продолжает с того же места. Если программа собралась, но не открывается, пришлите то, что напечатает `"target/macos/app/Video Editor.app/Contents/MacOS/video-editor"`.

## Установка на Mac

Откройте `video-editor-macos-arm64.dmg` из [релиза](https://github.com/alex-oleshkevich/video-editor/releases) и перетащите Video Editor на значок Applications. Подписи Apple у программы пока нет, поэтому macOS предложит переместить её в Корзину. Нажмите не «Переместить в Корзину», а «Готово», затем «Системные настройки → Конфиденциальность и безопасность → Всё равно открыть». Или после копирования выполните в Терминале:

```sh
xattr -dr com.apple.quarantine "/Applications/Video Editor.app"
```

## Релиз

Поставьте версию в `Cargo.toml`, закоммитьте и отправьте тег с той же версией:

```sh
git tag -m v0.1.0 v0.1.0
git push origin v0.1.0
```

GitHub соберёт программу для Mac, Linux и Android и выложит файлы на [страницу релизов](https://github.com/alex-oleshkevich/video-editor/releases). Тег с дефисом, например `v0.1.0-beta.1`, выходит как пробная версия. Если сборка упала, релиз не появится. Когда у GitHub нет свободного Mac, он отменяет сборку через 15 минут: запустите её ещё раз кнопкой «Re-run failed jobs». APK подписывается ключом из `.secrets/android.yaml`; GitHub открывает этот файл секретом репозитория `SOPS_AGE_KEY`, без него релиз не выйдет.

GitHub подписывает каждый файл релиза: подпись говорит, каким workflow и из какого коммита он собран. Проверить скачанный файл (нужен [GitHub CLI](https://cli.github.com)):

```sh
gh attestation verify <файл> --repo alex-oleshkevich/video-editor
```

Для Android 10 или новее скачайте `video-editor-android.apk`, откройте его на телефоне и разрешите установку из этого источника.

## Секреты

Секреты лежат в `.secrets/` и зашифрованы [SOPS](https://github.com/getsops/sops) и [age](https://github.com/FiloSottile/age); кто может их открыть, записано в `.sops.yaml`. Репозиторий публичный, поэтому незашифрованный секрет в него попадать не должен.

```sh
sops edit .secrets/android.yaml                           # посмотреть или изменить
sops edit .secrets/<имя>.yaml                             # новый файл
sops updatekeys .secrets/android.yaml                     # после смены списка в .sops.yaml
```

`android.yaml` хранит ключ подписи APK. Заменить его нельзя: с другим ключом обновление не встанет поверх старой версии.

## Документы

- [Все фичи](docs/features.md)
- [Фичи редактора](docs/editor-features.md)
- [Юзкейсы](docs/use-cases.md)
- [Агенты, модели, ACP, бюджет](docs/agents.md)
- [Стек и библиотеки](docs/stack.md)

Created in [T3 Code](https://t3.codes).
