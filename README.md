<p align="center">
  <img src="assets/icon.png" width="112" alt="td.cat logo">
</p>

<h1 align="center">td.cat</h1>

<p align="center">
  <b>Перезбірка PDF, DOCX і PPTX у чисту відтворювану верстку з перевіркою, і переклад за потреби.</b><br>
  Rebuild PDF, DOCX and PPTX into a clean, verified, reproducible layout, and translate when needed. Rust, Windows, one folder.
</p>

<p align="center">
  <a href="https://github.com/yevheniikhan/td.cat/actions/workflows/ci.yml"><img src="https://github.com/yevheniikhan/td.cat/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/yevheniikhan/td.cat/releases"><img src="https://img.shields.io/github/v/release/yevheniikhan/td.cat?include_prereleases&label=Windows%20x64" alt="Release"></a>
  <img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-166534" alt="License">
  <img src="https://img.shields.io/badge/rust-1.95%2B-orange" alt="Rust 1.95+">
</p>

<p align="center"><img src="docs/img/gui-rebuild.png" width="900" alt="td.cat: оригінал і перезбірка поруч, вердикт перевірки внизу"></p>

**td.cat** розбирає документ (PDF, скан, DOCX, PPTX) на структуру: заголовки, абзаци, списки, таблиці,
рисунки, підписи, колонтитули, і **перезбирає** його в нову чисту верстку. Результат одразу
**перевіряється**: весь текст на місці й у порядку читання, рисунки збережені, нічого не виходить за
сторінку, заголовки не лишаються самі внизу сторінки, а дві незалежні збірки дають байт в байт
однаковий PDF. Оригінал і перезбірку видно поруч, сторінка до сторінки; звіт перевірки зберігається в
HTML. **Переклад** є необов'язковим кроком: «Перекласти й перезібрати» перекладає текст (DeepL, Gemini,
Claude, локальні моделі, Trados чи memoQ через XLIFF) і перезбирає переклад у тій самій верстці з тією
самою перевіркою.

### Як це працює

1. **Відкрити** файл: td.cat одразу перезбирає й перевіряє його.
2. Подивитися оригінал і перезбірку поруч; унизу вердикт: ПЕРЕВІРКУ ПРОЙДЕНО або перелік проблем.
3. **Зберегти PDF** або взяти інший формат з меню **Вихід** (DOCX, PPTX, PNG, Typst).
4. За потреби **Перекласти й перезібрати**; сегменти можна відредагувати на вкладці **Переклад**.

### Чому результат повторюваний

* верстку визначає дизайн-система, а не випадкові параметри: один кегль основного тексту (9–12,5 pt),
  фіксована шкала заголовків (×1,75, ×1,4, ×1,18, ×1,05), відступи в em, поля на сітці 2 мм;
* шрифти вбудовано в програму (PT Serif і PT Sans від ParaType, OFL), системні не використовуються,
  тож на різних комп'ютерах однакові гліфи й переноси;
* Typst вбудовано, PDF без дати створення; перевірка двічі компілює документ і порівнює SHA-256;
* PDFium для рисунків постачається однієї версії (chromium/8179).

Програма виросла з технічної концепції «PDF/DOCX/PPTX-перекладач» (грудень 2026): спільний проміжний
формат (IR), два режими для PDF (A: перезбірка; B: накладення в ті самі рамки), кілька виходів з одного
IR, скани з OCR (у тому числі PaddleOCR-VL-1.8), препрес, CAT-функціонал, глосарії, версіонування IR з
відкатом, MCP-сервер.

<p align="center"><img src="docs/img/modes-a-b.png" width="900" alt="Оригінал, режим B (накладення з переносами) і режим A (перезбірка через Typst)"></p>
<p align="center"><sub>Оригінал · режим B: переклад у тих самих рамках, з українськими переносами · режим A: новий документ, текст перетікає, рисунки вирізано з перекладеного накладення</sub></p>

## Зміст

- [Можливості](#можливості)
- [Встановлення на Windows](#встановлення-на-windows)
- [Швидкий старт](#швидкий-старт)
- [Провайдери перекладу](#провайдери-перекладу)
- [Робота з Trados і memoQ](#робота-з-trados-і-memoq)
- [Claude через MCP](#claude-через-mcp)
- [Пам'ять перекладів, глосарії, аудит](#памʼять-перекладів-глосарії-аудит)
- [Контроль якості](#контроль-якості)
- [Архітектура](#архітектура)
- [Збирання з вихідного коду](#збирання-з-вихідного-коду)
- [Обмеження й дорожня карта](#обмеження-й-дорожня-карта)
- [English summary](#english-summary)

## Можливості

| Що | Як у td.cat 0.2 |
|---|---|
| **Перевірка перезбірки** | Покриття тексту (кожен заголовок, абзац, пункт списку, клітинка, підпис має бути в результаті), порядок читання, рисунки, текст поза сторінкою, заголовки в кінці сторінки, кількість розмірів шрифту, вбудовані шрифти, відтворюваність (дві компіляції, SHA-256). HTML-звіт зі сторінками оригіналу й перезбірки поруч. У командному рядку код завершення 2, якщо перевірку не пройдено. |
| **PDF, режим A (перезбірка)** | IR → семантична модель (заголовки за рівнями, абзаци, списки, таблиці, рисунки, лінійки, колонтитул, нумерація сторінок, порядок читання з урахуванням колонок) → Typst → новий PDF. Вирівнювання, переноси за українськими правилами, RTL, нові сторінки, якщо переклад довший. Рисунки вирізаються з перекладеного накладення, тож підписи всередині діаграм уже перекладені. Typst вбудовано, зовнішніх програм не треба. |
| **Перезбірка без перекладу** | Основний режим: чистий PDF з перетіканням, скан → текстовий PDF, DOCX чи PPTX, конвертація між форматами. Кнопка **Перезібрати**, меню **Вихід → Без перекладу**, `tdcat rebuild`, MCP `rebuild` з `source_only`. |
| **Три виходи з одного IR** | PDF (A або B), редагований DOCX (flow: стилі, списки, таблиці, рисунки, колонтитули, номери сторінок), DOCX і PPTX фіксованої верстки (сторінка без тексту як тло + текстові рамки, «сторінка = слайд»), PNG/JPEG кожної сторінки, вихідний код Typst. |
| **Скани** | OCR: [PaddleOCR-VL-1.8](docs/paddleocr-vl.md) (рамки, типи областей, порядок читання й таблиці від PP-DocLayoutV4, текст від розпізнавача 0.9B; сервер у Docker/WSL2 чи в мережі), вбудований OCR Windows (Windows.Media.Ocr), Tesseract, якщо встановлено, або візуальна модель обраного провайдера (Gemini, Claude, Ollama, OpenAI). Зображення на скані знаходяться й зберігаються як рисунки; колонтитули й номери сторінок розпізнаються. Колір тексту й тла береться зі скану; під час накладення фон зафарбовує вихідний текст, і переклад набирається поверх. Окремо: «пошуковий» PDF з невидимим шаром тексту. |
| **Препрес** | Перевірка: вбудовані шрифти, роздільність зображень, колірні простори, TrimBox/BleedBox, OutputIntent. Виліт (bleed) з TrimBox/BleedBox. CMYK і PDF/X-3 через Ghostscript, якщо він встановлений. |
| **PDF, режим B (накладення)** | Overlay: оригінальний PDF лишається, видаляються лише текстові об'єкти перекладених блоків, переклад набирається в ті самі bbox. Векторна графіка, растри, колірні простори й прозорість не перезбираються. |
| Підгонка довжини | Спершу оригінальний кегль у bbox; далі розширення в білий простір (праворуч до межі тексту чи найближчого об'єкта, донизу до наступного блоку чи графіки); далі бінарний пошук кегля, не нижче 85 % оригіналу. Переповнення стає FAIL у QA. |
| Стилі всередині речення | Жирні й курсивні фрагменти PDF стають тегами і набираються відповідними накресленнями (і в B, і в A), навіть якщо фраза розривається між рядками. |
| Переноси й кегль | Переноси за шаблонами мови перекладу (≥ 2 літери з кожного боку); основний текст одного стилю має один кегль на весь документ; одиночні рядки, що не вміщаються, стискаються по горизонталі до 90 %. |
| Таблиці в PDF | Таблиці з лініями розпізнаються за векторною графікою; текст групується по клітинках; режим A перебудовує їх справжніми таблицями. |
| Метадані PDF | Назва документа, закладки, тексти анотацій перекладаються; `/Lang` і Producer встановлюються; для підписаного PDF QA попереджає, що підпис буде недійсним. |
| Шрифти | Оригінальна гарнітура, якщо встановлена; інакше метрично сумісна заміна з кирилицею (Arial/Liberation Sans/Arimo для Helvetica, Times/Liberation Serif/Tinos, Courier); перевірка покриття гліфів по кожному символу. |
| Класифікація блоків | Оцінка ймовірності перекладу з вагами ознак: смуги полів 7 %, повтор на ≥ 60 % сторінок, поворот, IBAN, ЄДРПОУ/РНОКПП, стандарти (ДСТУ, ISO), нумерація сторінок, e-mail, URL, координати, дати, математичні й моноширинні шрифти, частка цифр, дрібний кегль. ≥ 0,7 перекладати, < 0,35 не перекладати, між ними «уточнити»; причини й оцінка видно в екрані «Блоки», де рішення змінюється одним кліком. |
| **DOCX** | Без Word і LibreOffice. Нормалізація фрагментованих ранів (rsid, proofErr), закладки й коментарі виносяться на межі абзацу. Жирне слово, верхній індекс, гіперпосилання, вставка з рецензування стають парними тегами; табуляції, розриви, зображення, поля, виноски, формули, видалений текст стають одиночними. Колонтитули, виноски, кінцеві виноски, таблиці, текстові поля. Неперекладені частини пакета копіюються байт у байт. |
| **PPTX** | Слайди й нотатки доповідача, заголовки за плейсхолдером, bbox фігур в EMU, `a:br`, поля (номер слайда), `lang` у `a:rPr` змінюється на мову перекладу. |
| Діаграми, SmartArt, alt-текст | Назви діаграм, назви рядів і категорії (DOCX і PPTX), тексти SmartArt (модель даних і кеш малюнка), описи зображень і фігур (`descr`). Для мов RTL додаються `w:bidi`/`w:rtl` і `a:pPr rtl`. |
| Сегментація | Речення за правилами SRX з абревіатурами EN/UK (Fig., e.g., et al., рис., табл., тис.); ніколи не ріже всередині парного тегу. |
| Захист фрагментів | Числа, URL, e-mail, посилання [3, 4], терміни «не перекладати» замінюються непрозорими тегами за один прохід; числа локалізуються (91.4% → 91,4 %). |
| Політика лапок | `preserve`, `target-uk` («…», „…“), `target-uk-02bc` (апостроф U+02BC). QA перевіряє саме обрану політику. |
| **CAT-ядро** | Статуси (не перекладено → перекладено → перевірено → затверджено / відхилено) з відображенням у SDLXLIFF `conf` і XLIFF 2.0 `state`; затверджене й перевірене автоматично потрапляє в TM. |
| Пам'ять перекладів | SQLite FTS5 з триграмами + зважена схожість (слова 60 %, символи 40 %, штрафи за теги й числа); контекстний збіг 101 % як Context Match / ICE. TMX 1.4b імпорт/експорт. |
| Інкрементальність | Нова версія того самого файлу бере переклади незмінених сегментів (101 %, Document Match); рішення користувача щодо блоків зберігаються. |
| Глосарії | SQLite, таксономія категорій (closure table), base/temp, verified/unverified з URL джерела, ревізії, злиття з пріоритетами й звітом конфліктів, CSV/TSV і TBX імпорт, TBX експорт для MultiTerm, вивантаження глосарія в DeepL. |
| Версіонування IR | Кожен стан IR є комітом (SHA-256 канонічного JSON) з батьком і коренем Меркла по сегментах; diff у стилі JSON Patch, гілки, відкат до будь-якого коміту (`tdcat history`, `diff`, `checkout`, вікно «Версії»). |
| Аудит | Журнал подій лише на додавання (тригери забороняють UPDATE/DELETE) на хеш-ланцюгу SHA-256, перевірка цілісності. |
| QA | Жорсткі гейти й м'які перевірки (див. нижче), повторне відкриття результату, попіксельна незмінність заблокованих блоків, SSIM нетекстової графіки, звіт JSON і HTML. |
| Інтерфейс | egui/wgpu: перемикач режимів A/B, меню «Вихід» з усіма форматами, прев'ю сторінки з масштабом, перетягування і зміна розміру блоку на сторінці, скасування й повтор (Ctrl+Z, Ctrl+Y), екран «Блоки» з рішеннями й причинами, «Версії» з відкатом, препрес-перевірка, конкорданс у TM, сітка сегментів, редактор з тегами `{1}…{/1}`, інспектор, терміни, менеджер глосаріїв, звіт QA, журнал аудиту. Українська й англійська мови інтерфейсу. |
| CLI і MCP | Усе, що є в інтерфейсі, доступне з командного рядка та для Claude Desktop / Claude Code через MCP. |

<p align="center"><img src="docs/img/docx.png" width="820" alt="DOCX: жирний і курсив усередині речення, таблиця, колонтитул, лапки за політикою target-uk"></p>
<p align="center"><img src="docs/img/pptx.png" width="820" alt="PPTX: заголовок, маркований список з рівнями, курсив, текстове поле"></p>

## Встановлення на Windows

1. Завантажте `td.cat-<версія>-windows-x64.zip` зі сторінки [Releases](https://github.com/yevheniikhan/td.cat/releases).
2. Розпакуйте в будь-яку теку, наприклад `C:\Program Files\td.cat`. Усередині:
   - `tdcat-gui.exe`: графічний застосунок;
   - `tdcat.exe`: командний рядок і MCP-сервер;
   - `pdfium.dll`: рушій PDF ([bblanchon/pdfium-binaries](https://github.com/bblanchon/pdfium-binaries), chromium/8179);
   - `fonts\`: необов'язкова тека для власних шрифтів TTF/OTF.
3. Запустіть `tdcat-gui.exe`. Інсталятор, Python, .NET чи Office не потрібні; Windows 10/11 x64.

Бінарні файли не підписані сертифікатом, тому SmartScreen може попередити при першому запуску
(«Докладніше» → «Виконати в будь-якому разі»). Дані зберігаються в `%APPDATA%\td.cat\`
(`tdcat.db`: TM, глосарії, історія; `settings.json`: налаштування; ключі API там у відкритому вигляді,
тому на спільних комп'ютерах краще задавати їх змінними середовища).

## Швидкий старт

### Інтерфейс

Вкладка **Перезбірка** (головна):

1. **Відкрити** (або перетягнути файл у вікно) PDF, скан, DOCX чи PPTX. Перезбірка й перевірка
   запускаються одразу.
2. Ліворуч оригінал, праворуч перезбірка, сторінки гортаються разом. Унизу вердикт і числа: текст на
   місці, порядок читання, сторінки, рисунки, розміри тексту, шрифти, відтворюваність, SHA-256.
3. **Зберегти PDF…**, **Відкрити звіт** (HTML зі сторінками поруч) або **Вихід** для інших форматів.
4. **Перекласти й перезібрати**: обрати провайдера (DeepL, Gemini, Claude, Ollama, OpenAI-сумісний,
   Pseudo для перевірки верстки без API); праворуч з'явиться перезбірка перекладу з тією ж перевіркою.

Вкладка **Переклад** (CAT): сітка сегментів, редактор з тегами `{1}жирне{/1}` і `{2/}`, TM, терміни,
історія сегмента, режим B (накладення в ті самі рамки PDF), екрани **Блоки** (що перекладати і чому),
**Версії** (відкат), **Препрес-перевірка**; блок на сторінці можна пересунути або змінити його розмір.

<p align="center"><img src="docs/img/gui-blocks.png" width="820" alt="Екран «Блоки»: рішення перекладати, уточнити чи залишити, з причиною й оцінкою класифікатора"></p>

| Клавіші | Дія |
|---|---|
| Ctrl+Enter | Підтвердити переклад і перейти до наступного неперекладеного |
| Ctrl+R | Позначити «перевірено» (сегмент іде в TM) |
| Ctrl+↑ / Ctrl+↓ | Попередній / наступний сегмент |
| Ctrl+1…3 | Вставити збіг TM |
| Ctrl+Shift+S, Ctrl+Insert | Скопіювати джерело |
| Ctrl+S | Зберегти проєкт (`*.tdcat.json`) |
| Ctrl+Z / Ctrl+Y | Скасувати / повторити зміну блоку (рішення, положення, розмір, відкат версії) |

### Командний рядок

```powershell
# головний сценарій: перезібрати й перевірити (report.rebuilt.pdf + report.rebuilt.check.html)
tdcat rebuild report.pdf
# перекласти й перезібрати переклад з тією самою перевіркою (report.uk.pdf + звіт)
tdcat rebuild report.pdf -p deepl --to uk
# інший вихід з того самого розбору
tdcat rebuild scan.pdf -f docx

# структура документа й класифікація блоків
tdcat info report.pdf --blocks

# повний конвеєр: IR → TM → DeepL з глосарієм акаунта → збирання → QA (JSON + HTML)
$env:DEEPL_AUTH_KEY = "…"
tdcat translate report.pdf -p deepl --deepl-glossary <id> --quotes target-uk

# Gemini з моделлю з живого списку
tdcat models gemini
tdcat translate slides.pptx -p gemini:models/<модель>

# локально й офлайн
tdcat translate contract.docx -p ollama:qwen3:14b --glossary 1,3

# режим A і кілька виходів з одного перекладу
tdcat translate report.pdf -p deepl --mode A --also docx,pptx-fixed,png
tdcat rebuild report.pdf --use-translation -f docx-fixed   # pdf-a | pdf-b | docx | docx-fixed | pptx-fixed | png | jpg | typ | pdf-ocr | pdf-x | pdf-cmyk

# скани: OCR автоматично (PaddleOCR-VL → Windows OCR → Tesseract → візуальна модель) або вибір рушія
tdcat translate scan.pdf -p gemini --ocr vision --also pdf-ocr
tdcat --ocr paddle --paddle-url http://127.0.0.1:8080 translate scan.pdf -p deepl --mode A

# використати збережений переклад (без нового перекладу)
tdcat rebuild report.pdf --use-translation -f docx-fixed

# препрес
tdcat preflight report.uk.pdf --bleed 3

# Trados / memoQ
tdcat export report.docx -f sdlxliff        # або xliff2, xliff12 (memoQ), bilingual-docx, ir-xml, ir-json
tdcat import report.docx report.uk.sdlxliff # переклади назад → report.uk.docx + QA

# версії
tdcat history report.pdf
tdcat diff <коміт1> <коміт2>
tdcat checkout report.pdf <коміт> -o report.v1.uk.pdf --branch client-v1

# TM, глосарії, аудит
tdcat tm import memory.tmx --from en --to uk
tdcat glossary create "Ліси" --category "лісове господарство/ДЗЗ"
tdcat glossary import 1 terms.tsv           # src;tgt;verified|unverified;url, або .tbx
tdcat glossary push-deepl 1                 # глосарій у DeepL → id для --deepl-glossary
tdcat tm concordance "лісове господарство"
tdcat audit --verify
```

`tdcat --help` і `tdcat <команда> --help` показують усі параметри.

## Провайдери перекладу

| Сценарій | Глосарій | Теги | Контекст | Офлайн | Ключ |
|---|---|---|---|---|---|
| `deepl` | глосарій акаунта (ID) + наші терміни «не перекладати» | `tag_handling=xml`, `ignore_tags=x` | сусідні сегменти в `context` | ні | `DEEPL_AUTH_KEY` (ключі `:fx` ідуть на api-free) |
| `gemini[:модель]` | наш, у промпті | так | так | ні | `GEMINI_API_KEY` |
| `claude[:модель]` | наш, у промпті | так | так | ні | `ANTHROPIC_API_KEY` |
| `ollama[:модель]` | наш, у промпті | так | так | **так** | не потрібен |
| `openai[:модель]` | наш, у промпті | так | так | з LM Studio / llama.cpp | `OPENAI_API_KEY` або без ключа |
| `pseudo`, `copy` | ні | так | ні | так | тест верстки й round-trip |

Списки моделей завжди живі (`tdcat models <провайдер>` або ⟳ у налаштуваннях): Gemini через
`models.list` з фільтром `generateContent`, Claude через `/v1/models`, Ollama через `/api/tags`.
Після кожного провайдера td.cat відновлює захищені фрагменти, перевіряє теги, безпечно ремонтує
загублені одиночні теги (зображення ніколи не зникають) і позначає сегменти, які треба уточнити.

## Робота з Trados і memoQ

- **SDLXLIFF** для Trados Studio: теги з `tag-defs`, `sdl:seg` з `conf`, `origin`, `percent`,
  `text-match="SourceAndTarget"` для контекстних збігів і `locked` для 100 %. Публічної схеми RWS немає,
  тому генератор зроблено за реальними файлами; перевірте на своїй інсталяції Trados.
- **XLIFF 2.0** для memoQ, Phrase, OmegaT, Smartcat: `<pc>`/`<ph>`, `state` зі статусу сегмента.
- **XLIFF 1.2 / MQXLIFF** для memoQ і Wordfast: `<g>`/`<x>`, статуси з `state` або `mq:status`.
- **TMX 1.4b** для обміну пам'яттю (`.sdltm` читається лише через експорт у TMX), **TBX** (v2 і v3) для MultiTerm і memoQ в обидва боки.
- **Двомовний DOCX** для рецензування поза CAT.

Глосарій застосовується в передперекладі td.cat до експорту, бо попередній переклад у Trados бере TM,
а MultiTerm лише підказує терміни (концепція, модуль глосаріїв).

## Claude через MCP

`tdcat.exe mcp` запускає сервер Model Context Protocol (stdio, JSON-RPC). Claude читає сегменти з
тегами, пише переклади, сервер перевіряє теги й плейсхолдери та збирає файл.

```json
{
  "mcpServers": {
    "tdcat": { "command": "C:\\Program Files\\td.cat\\tdcat.exe", "args": ["mcp"] }
  }
}
```

Інструменти: `open_document`, `get_segments`, `translate_segment`, `translate_batch`, `set_status`,
`tm_lookup`, `glossary_lookup`, `verify`, `rebuild`, `export_cat`, `import_cat`, `save_project`.
Докладніше: [docs/mcp.md](docs/mcp.md).

## Пам'ять перекладів, глосарії, аудит

- **TM**: кандидати з FTS5 (триграми), оцінка 0–101; показ від 70 %, автовставка 100 % або лише 101 %.
- **Глосарії**: пріоритет злиття «перевизначення документа > явний порядок > глибша категорія >
  verified > свіжіший»; конфлікти видно в інтерфейсі й CLI. Записи тимчасових глосаріїв мають URL
  джерела й статус «неперевірено» і не вважаються еталоном, доки їх не підтвердить людина.
- **Історія**: кожна правка сегмента (`segment_version`), кожне завдання перекладу (`translation_job`)
  з провайдером, глосаріями, комітом IR і хешем результату.

## Контроль якості

| Жорсткі гейти (FAIL) | М'які перевірки (попередження) |
|---|---|
| теги: кількість, ID, вкладеність | неперекладені сегменти |
| заблоковані блоки не змінено | числа джерела й перекладу |
| лапки відповідають політиці | терміни глосарія (зі стемінгом для відмінків) |
| немає порожніх перекладів | співвідношення довжин |
| позиції: текст PDF не виходить за bbox | переклад збігається з джерелом |
| гліфи: шрифт має всі символи | пробіл перед розділовим знаком, подвійний пробіл, суміш латиниці й кирилиці в слові |
| результат відкривається повторно (структура OOXML, PDF) | SSIM нетекстової графіки ≥ 0,9 |
| заблоковані блоки PDF попіксельно ті самі | підписаний PDF втратить підпис |

## Архітектура

```mermaid
flowchart LR
  A[PDF / DOCX / PPTX] --> P[parse\npdf: PDFium\nooxml: власний XML]
  P --> IR[(IR\nблоки, сегменти,\nстилі, теги)]
  IR --> TM[TM та інкрементальність]
  TM --> PR[провайдер\nDeepL, Gemini, Claude,\nOllama, OpenAI, MCP]
  PR --> V[відновлення плейсхолдерів\nперевірка тегів]
  V --> IR
  IR --> CAT[XLIFF 2.0 / SDLXLIFF / TMX]
  CAT --> IR
  IR --> AS[збирання\nB: PDF overlay, DOCX, PPTX\nA: Typst, DOCX flow/fixed, PPTX]
  AS --> QA[QA: гейти + звіт]
  IR --> ST[(SQLite: TM, глосарії,\nкоміти IR, аудит)]
```

| Крейт | Відповідальність |
|---|---|
| `tdcat-ir` | IR: документ, частини, блоки, сегменти, стилі, теги, статуси, канонічний JSON/XML, коміти |
| `tdcat-segment` | інлайн-розмітка й теги, перевірка тегів, захист фрагментів, числа, лапки, сегментація речень |
| `tdcat-ooxml` | DOCX/PPTX ⇄ IR без втрат, двомовний DOCX |
| `tdcat-pdf` | PDFium: розбір, групування, таблиці, класифікація, overlay, шрифти, підгонка, переноси, метадані, OCR-блоки, препрес, рендер |
| `tdcat-rebuild` | режим A: семантична модель, Typst → PDF, DOCX flow, DOCX/PPTX fixed |
| `tdcat-providers` | DeepL, Gemini, Claude, Ollama, OpenAI-сумісні, pseudo/copy |
| `tdcat-cat` | XLIFF 2.0, XLIFF 1.2/MQXLIFF, SDLXLIFF, TMX, TBX |
| `tdcat-store` | SQLite: TM, глосарії, коміти IR, завдання, версії сегментів, аудит |
| `tdcat-qa` | гейти й звіт |
| `tdcat-core` | конвеєр, спільний для GUI, CLI й MCP; OCR; виходи; перевірка результату |
| `tdcat-mcp` | MCP-сервер |
| `app` | `tdcat.exe` (CLI) і `tdcat-gui.exe` (egui) |

Докладніше: [docs/architecture.md](docs/architecture.md), [docs/cat-formats.md](docs/cat-formats.md).

## Збирання з вихідного коду

Потрібні Rust 1.95+ (MSVC на Windows) і PDFium для PDF-функцій.

```powershell
git clone https://github.com/yevheniikhan/td.cat
cd td.cat
cargo build --release
# PDFium: https://github.com/bblanchon/pdfium-binaries/releases/tag/chromium%2F8179
# покладіть pdfium.dll у target\release або задайте TDCAT_PDFIUM_DIR
cargo test --workspace
```

Тестові файли генерує `python fixtures/make_fixtures.py` (python-docx, python-pptx, reportlab).
CI збирає й тестує на Windows і Linux; тег `v*` публікує ZIP для Windows із `pdfium.dll`.

## Обмеження й дорожня карта

Реалізовано фази концепції 0–6. Чого ще немає або що працює з застереженнями:

| Тема | Стан |
|---|---|
| Таблиці PDF без ліній (лише вирівнювання) | у режимі A стають абзацами; таблиці з лініями перебудовуються |
| Шар редагування (redaction) і повний набір правил української пунктуації | у плані |
| Семантичний QA (LaBSE, GLiNER через ONNX) | у плані; візуальний вердикт LLM є в бібліотеці (`vision_verdict`) |
| Політика для рецензування DOCX (прийняти/відхилити зміни перед перекладом) | у плані; вставки й видалення зберігаються як теги |
| Тексти у Form XObject PDF, вертикальний текст CJK | у плані |
| PDF/X-3 | залежить від Ghostscript (окрема програма); без нього CMYK-експорт недоступний |
| Підпис бінарних файлів, інсталятор MSI | у плані |

Помилки й ідеї: [Issues](https://github.com/yevheniikhan/td.cat/issues).

## Ліцензія

MIT або Apache-2.0 на вибір. PDFium (BSD-3/Apache-2.0) завантажується як окрема DLL, Typst (Apache-2.0)
вбудовано, шрифти PT Serif і PT Sans (ParaType, SIL Open Font License 1.1) вбудовано в програму, текст
ліцензії в `assets/fonts/OFL.txt`. AGPL-компонентів (MuPDF, PyMuPDF) немає; Ghostscript не постачається і запускається лише як
окрема програма, якщо користувач його встановив, тож закритий дистрибутив можливий без комерційних ліцензій.

Автор: **Євгеній Хань** (Yevhenii Khan).

---

## English summary

**td.cat** rebuilds PDF, scans, DOCX and PPTX into a clean new layout and verifies the result: every
heading, paragraph, list item, table cell and caption present in reading order, figures kept, nothing
outside the page, no headings stranded at a page end, and two independent builds byte-identical
(bundled PT Serif/PT Sans fonts, embedded Typst, no timestamps). Original and rebuild are shown side by
side with an HTML report. Translation is an optional step: "Translate and rebuild" translates the text
and rebuilds the translation in the same layout with the same checks. It is a native Windows application
written in Rust (egui GUI, CLI and an MCP server) with a CAT core.

- **Main workflow:** `tdcat rebuild file` → `file.rebuilt.pdf` and `file.rebuilt.check.html` (exit code 2
  when the check fails); `tdcat rebuild file -p deepl --to uk` translates first.

- **Two PDF modes:** mode A rebuilds the document from the IR through an embedded Typst compiler
  (reflow, Ukrainian hyphenation, tables, figures cut from the translated overlay, new pages when the
  text grows); mode B overlays the translation in the original boxes. One IR also yields an editable
  DOCX, fixed-layout DOCX/PPTX, PNG/JPEG pages and Typst source.
- **Scans and print:** OCR through PaddleOCR-VL-1.8 (layout boxes, labels, reading order, tables;
  served over HTTP, see docs/paddleocr-vl.md), Windows OCR, Tesseract or a vision model, background-matched cover
  for scanned text, searchable PDF; preflight, bleed, CMYK and PDF/X-3 through Ghostscript.
- **PDF overlay (mode B):** the original PDF is kept; only text objects of translated blocks are
  replaced in the same bounding boxes. Text first grows into white space, then shrinks (never below
  85 %, one size per body style, horizontal scaling ≥ 90 % for single lines, hyphenation); inline
  bold/italic is kept; ruled tables are detected; title, bookmarks and annotations are translated;
  fonts are matched metrically with Cyrillic coverage; overflow and missing glyphs fail QA.
- **DOCX/PPTX without Office:** run fragmentation is normalised, inline formatting, links, tracked
  insertions, images, fields and footnotes become opaque tags, and untouched parts are copied
  byte for byte.
- **Providers:** DeepL (account glossaries, XML tag handling), Google Gemini, Anthropic Claude,
  Ollama, any OpenAI-compatible server, Claude via MCP, plus offline pseudo-translation.
- **CAT:** sentence segmentation, protected numbers/URLs/citations, quote policies, segment statuses
  mapped to Trados and XLIFF 2.0, SQLite translation memory with fuzzy and context (101 %) matches,
  TMX, concordance, glossaries with taxonomy and priority merge, TBX import/export, DeepL glossary
  upload, SDLXLIFF, XLIFF 2.0 and XLIFF 1.2/MQXLIFF round trips, charts, SmartArt and alt text,
  incremental updates, versioned IR with Merkle roots, diffs, branches and rollback, append-only
  hash-chained audit log.
- **QA:** hard gates (tags, locked blocks, quotes, empty, positions, glyphs, re-parse, locked-block
  pixels) and soft checks (SSIM of graphics, numbers, terms, punctuation), with JSON and HTML reports.
- **GUI:** main Rebuild screen (original | rebuild, verdict, save PDF, report, translate and rebuild);
  Translation tab with segments, mode A/B switch, output menu, zoomable preview with drag-to-move and resize of blocks,
  undo/redo, block review with classifier reasons, version history with rollback, preflight.

Download the Windows build from [Releases](https://github.com/yevheniikhan/td.cat/releases), unzip and
run `tdcat-gui.exe`. Build from source with `cargo build --release` and put `pdfium.dll` next to the
executables. Dual-licensed under MIT or Apache-2.0.
