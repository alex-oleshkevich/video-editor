<img src="assets/icon.svg" width="64" height="64" alt="">

# Video editor

Видеоредактор для Reels, TikTok, Stories и Shorts с ИИ-агентом в боковой панели. Работает первая часть десктопа: монтаж, титры, субтитры, музыка, цвет, эффекты, переходы, история, экспорт и агент в чате (Claude Code или своя команда по ACP). Встроенный агент через OpenRouter, платная генерация с бюджетами и библиотека тоже написаны. Android ещё не написан.

## Запуск

Нужны Rust, `just`, clang, nasm, pkgconf, FFmpeg с заголовками, на Linux ещё wayland, libxkbcommon, fontconfig и alsa-lib. Для Claude Code в чате нужны он сам и Node.js.

```
just run
```

## Архив для Linux

Команда `just package-linux <каталог>` требует Docker и собирает приложение и FFmpeg в Debian 12 с glibc 2.36. В каталоге появятся два файла: архив приложения с динамическими библиотеками и лицензиями и соседний архив `-sources.tar.gz` с исходниками кодеков.

`bash install.sh` из распакованного архива ставит программу в домашнюю папку без прав администратора и добавляет её в меню приложений. Обновление и удаление описаны в `README.txt` архива.

Для запуска нужны glibc 2.36 или новее, системные библиотеки ALSA, Fontconfig, Wayland и XKB, VA-API, libdrm, zlib, библиотеки C/C++ и рабочий графический сеанс с драйвером Vulkan. Точный список связанных системных библиотек лежит в `system-libraries.txt` в архиве. Если библиотеки нет, запуск из терминала покажет её имя в ошибке `error while loading shared libraries`. Для программного H.264 достаточно библиотек из архива, установленный FFmpeg и аппаратный кодировщик не требуются.

Сборка архивов с собственным FFmpeg для macOS и Windows ещё не настроена.

## Документы

- [Все фичи](docs/features.md)
- [Фичи редактора](docs/editor-features.md)
- [Юзкейсы](docs/use-cases.md)
- [Агенты, модели, ACP, бюджет](docs/agents.md)
- [Стек и библиотеки](docs/stack.md)

Created in [T3 Code](https://t3.codes).
