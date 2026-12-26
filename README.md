<img src="assets/icon.svg" width="64" height="64" alt="">

# Video editor

Видеоредактор для Reels, TikTok, Stories и Shorts с ИИ-агентом в боковой панели. Работает первая часть десктопа: монтаж, титры, субтитры, музыка, цвет, эффекты, переходы, история, экспорт и агент в чате (Claude Code или своя команда по ACP). Встроенный агент, платные модели, библиотека и Android ещё не написаны.

## Запуск

Нужны Rust, `just`, clang, nasm, pkgconf, FFmpeg с заголовками, на Linux ещё wayland, libxkbcommon, fontconfig и alsa-lib. Для Claude Code в чате нужны он сам и Node.js.

```
just run
```

## Документы

- [Все фичи](docs/features.md)
- [Фичи редактора](docs/editor-features.md)
- [Юзкейсы](docs/use-cases.md)
- [Агенты, модели, ACP, бюджет](docs/agents.md)
- [Стек и библиотеки](docs/stack.md)

Created in [T3 Code](https://t3.codes).
