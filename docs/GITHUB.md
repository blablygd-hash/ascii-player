# Первая публикация ASCII Player на GitHub

Инструкция рассчитана на уже существующий аккаунт GitHub и подготовленную папку `~/ascii-player` с локальной веткой `main`. Шаги 1–4 относятся к первой публикации; для последующих обновлений используй шаг 7.

Git хранит историю изменений локально. GitHub размещает копию репозитория в твоём аккаунте. Коммит — сохранённый набор изменений; push — отправка коммитов на GitHub.

## 1. Войти через GitHub CLI

`gh` уже установлен на текущей машине. Выполни в своём терминале:

```sh
gh auth login --hostname github.com --git-protocol https --web --scopes workflow
gh auth setup-git
gh auth status
```

Первая команда предложит войти в браузере и подтвердить код. После успешного входа третья команда покажет активный аккаунт. Это стандартный [вход через GitHub CLI](https://cli.github.com/manual/gh_auth_login).

Право `workflow` нужно для загрузки файла `.github/workflows/check.yml`: [описание прав GitHub](https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/scopes-for-oauth-apps). Выполняй вход из своего обычного терминала; наличие авторизации в плагине ChatGPT для этого способа не требуется.

## 2. Указать автора коммитов

В [настройках email GitHub](https://github.com/settings/emails) включи `Keep my email addresses private`, если хочешь использовать GitHub-адрес `noreply`. Скопируй адрес, который показывает сам GitHub; он обычно имеет вид `ID+USERNAME@users.noreply.github.com`.

В следующих командах замени два примера на свой ник и скопированный адрес:

```sh
cd ~/ascii-player
git config user.name "ТВОЙ_НИК"
git config user.email "ТВОЙ_NOREPLY_EMAIL"
```

Эти настройки действуют только для этого репозитория. Псевдоним подходит для `user.name`. Email связывает коммиты с аккаунтом: [официальная инструкция](https://docs.github.com/en/account-and-profile/how-tos/email-preferences/setting-your-commit-email-address).

## 3. Сохранить первую версию локально

```sh
cd ~/ascii-player
git add Cargo.toml Cargo.lock src tests README.md LICENSE .gitignore .github docs assets CHANGELOG.md CONTRIBUTING.md
git diff --cached --stat
git commit -m "Initial release: ASCII video player with audio and quality controls"
```

В списке изменений будут исходники, документация, тесты и превью. Папка сборки `target/` и видеофайлы исключены через `.gitignore`. `Cargo.lock` добавляется: это приложение, и зафиксированные зависимости нужны для воспроизводимой сборки.

## 4. Создать репозиторий и отправить код

Следующая команда создаёт **публичный** репозиторий `ascii-player` в активном аккаунте, связывает его с папкой проекта и отправляет первый коммит:

```sh
gh repo create ascii-player --public --source=. --remote=origin --push --description "Terminal ASCII video player and MP4 converter with audio and adjustable quality. Built in Rust."
gh repo view --web
```

Если нужен закрытый репозиторий, замени `--public` на `--private`. Отдельно создавать репозиторий через сайт перед этой командой не нужно. Основание: [документация gh repo create](https://cli.github.com/manual/gh_repo_create).

Если репозиторий с таким именем уже создан на сайте и пустой, вместо `gh repo create` используй:

```sh
git remote add origin https://github.com/ТВОЙ_НИК/ascii-player.git
git push -u origin main
```

Для уже существующей локальной истории GitHub рекомендует создавать удалённый репозиторий без стартовых README, лицензии и `.gitignore`: [импорт локального кода](https://docs.github.com/en/migrations/importing-source-code/using-the-command-line-to-import-source-code/adding-locally-hosted-code-to-github). Эти файлы уже есть в проекте.

## 5. Оформить страницу проекта

На главной странице репозитория:

- В `About` оставь краткое английское описание из команды выше.
- Добавь темы: `rust`, `ascii-art`, `terminal`, `video-player`, `kitty`, `linux`.
- README уже содержит реальное превью, функции, совместимость, зависимости, команды сборки и горячие клавиши.
- Для первого релиза заявляй проверенную конфигурацию `Linux + Kitty`; Ghostty и WezTerm обозначены как экспериментальные.
- Открой `Actions`: workflow `Check` должен завершиться успешно после первого push. До этого момента работа CI на серверах GitHub ещё не подтверждена.

При желании темы можно добавить командой:

```sh
gh repo edit --add-topic rust --add-topic ascii-art --add-topic terminal --add-topic video-player --add-topic kitty --add-topic linux
```

Превью содержит ASCII-кадр из локального `badapple.mp4`, обработанный самим плеером при качестве `2` в монохромном режиме.

## 6. Сделать релиз 0.1.0

После успешного CI можно создать первую версию:

```sh
gh release create v0.1.0 --target main --title "ASCII Player v0.1.0" --notes-file CHANGELOG.md
```

GitHub добавит архивы исходников. Для первой публикации достаточно исходников и инструкции сборки; готовые Linux-бинарники и их автоматическую сборку можно подготовить отдельным следующим шагом.

## 7. Отправлять дальнейшие изменения

После правок из папки проекта:

```sh
git status
git add src README.md
git commit -m "Describe the change"
git push
```

В `git add` перечисляй файлы, которые действительно менял. Перед существенными правками запускай проверки из [README](../README.md#разработка-и-проверки).

## Что уже подготовлено

| Файл | Для чего |
| --- | --- |
| `README.md` | Главная страница и инструкция пользователя |
| `assets/preview.png` | Реальный пример ASCII-вывода |
| `LICENSE` | MIT-лицензия проекта |
| `.gitignore` | Исключение сборки и локальных видео |
| `Cargo.toml`, `Cargo.lock` | Метаданные проекта и зависимости |
| `.github/workflows/check.yml` | Форматирование, Clippy, Rust-тесты и терминальные проверки в CI |
| `docs/SPEC.md` | Техническое задание и границы поддержки |
| `CHANGELOG.md` | Возможности первой версии |

Сама публикация, вход в аккаунт и создание релиза этой инструкцией автоматически не выполняются.
