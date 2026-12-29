**Mac с Apple Silicon, macOS 14.2 или новее:** скачайте `video-editor-macos-arm64.dmg`, откройте его и перетащите Video Editor на значок Applications.

Подписи Apple у программы пока нет, поэтому при первом запуске macOS предложит переместить её в Корзину. Не нажимайте «Переместить в Корзину»: нажмите «Готово», затем откройте «Системные настройки → Конфиденциальность и безопасность» и нажмите «Всё равно открыть». Вместо этого можно после копирования выполнить одну команду в Терминале:

```sh
xattr -dr com.apple.quarantine "/Applications/Video Editor.app"
```

**Linux x86_64, glibc 2.36 или новее:** скачайте `video-editor-linux-x86_64.tar.gz`, распакуйте и запустите `video-editor` из распакованной папки.

Архивы `-sources` нужны только тем, кто хочет сам собрать кодеки.

Проверить, что файл собрал GitHub из этого репозитория и его не изменили: `gh attestation verify <файл> --repo alex-oleshkevich/video-editor` (нужен [GitHub CLI](https://cli.github.com)).
