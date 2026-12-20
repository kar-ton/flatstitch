# Технічне завдання: перенесення flatstitch на Rust і кросплатформний додаток (Linux .deb + Windows)

| | |
|---|---|
| Версія ТЗ | 1.0 (20.12.2026) |
| Вихідний проєкт | `kar-ton/flatstitch` v1.1.0 (Python 3, OpenCV, NumPy, SciPy, tifffile; GUI: GTK3 / Qt5 / Tk) |
| Цільова версія | flatstitch 2.0.0 (Rust) |
| Платформи | Linux (Debian 12+, Ubuntu 22.04+; amd64, опційно arm64) — пакет `.deb`; Windows 10/11 x64 — інсталятор `.msi` + portable `.zip` |

---

## 1. Мета

1. Переписати ядро зшивання сканів (реєстрація тайлів жорстким перетворенням + потокове змішування в TIFF) на Rust **без зміни алгоритму та результату**.
2. Зробити один кодовий базис для Linux і Windows: CLI + графічний інтерфейс.
3. На Linux **зберегти автовизначення графічної оболонки**: нативний GTK-інтерфейс на GTK-стільницях, нативний Qt-інтерфейс на KDE/LXQt, універсальний інтерфейс деінде — з тими самими правилами перевизначення, що й у v1.1.0.
4. Позбутися головних недоліків поточного пакування: venv у `postinst`, обов'язкового інтернету під час встановлення, хвилинного налаштування, залежності від системного Python.

### 1.1. Що отримує користувач

- `.deb` встановлюється за секунди, без мережі; `.msi` — звичайний інсталятор Windows.
- Обробка не повільніша за Python-версію (ціль — швидша, див. §9).
- Ті самі параметри CLI, ті самі 10 мов, той самий файл налаштувань.

---

## 2. Поточний стан (що переносимо)

Модулі v1.1.0 і їхні Rust-відповідники:

| Python | Призначення | Rust (крейт / модуль) |
|---|---|---|
| `flatstitch/features.py` | SIFT/ORB, kNN-матчинг + тест Лоу | `flatstitch-core::features` |
| `flatstitch/registration.py` | Kabsch, RANSAC (2 точки, адаптивний), граф пар, union-find, максимальне остовне дерево, початкові пози, bundle adjustment (Huber, TRF), auto-orient (кратне 90°) | `flatstitch-core::registration` |
| `flatstitch/compositor.py` | розмір полотна, 2×3 affine, warp локального bbox, feather-вага `(dist/peak)^p`, `StreamingCompositor`, crop, alpha | `flatstitch-core::compositor` |
| `flatstitch/io_utils.py` | читання 8/16-біт, gray/RGB/RGBA; запис TIFF (LZW/zlib/none, BigTIFF > 3.8 ГіБ, UNASSALPHA) | `flatstitch-core::image`, `flatstitch-core::tiff_out` |
| `flatstitch/pipeline.py` | оркестрація, незв'язні групи → `_partN`, оцінка пам'яті, попередження про прогалини | `flatstitch-core::pipeline` |
| `flatstitch/preview.py` | 8-біт RGB превʼю з компонуванням альфи на білому | `flatstitch-core::preview` |
| `flatstitch/i18n.py` + `locales/*.json` | 10 мов, ~90 ключів, іменовані плейсхолдери, fallback → en → ключ | `flatstitch-i18n` |
| `flatstitch/cli.py` | argparse, збирання шляхів (теки, glob), `--lang` до парсера | `flatstitch-cli` |
| `flatstitch_launcher.py` | вибір GTK/Qt/Tk за `XDG_CURRENT_DESKTOP` тощо | `flatstitch-launcher` |
| `flatstitch_gtk.py` / `flatstitch_qt.py` / `flatstitch_gui.py` | три інтерфейси з однаковим функціоналом | `flatstitch-gtk`, `flatstitch-qt`, `flatstitch-ui` (універсальний) |
| `flatstitch_native_common.py` | міст GUI → venv-підпроцес, `__FLATSTITCH_WRITTEN__` | **не потрібен**: GUI викликає ядро в процесі (фоновий потік) |
| `build-deb.sh`, `deb/…/DEBIAN/*` | збирання пакета, venv у postinst | `cargo-deb` + CI |

---

## 3. Архітектура

### 3.1. Cargo workspace

```
flatstitch/
├── Cargo.toml                 # [workspace]
├── crates/
│   ├── flatstitch-core/       # lib: алгоритм, I/O, без GUI-залежностей
│   ├── flatstitch-i18n/       # lib: каталоги (include_str! з locales/*.json)
│   ├── flatstitch-app/        # lib: спільна логіка GUI (стан, налаштування, конфіг, запуск задачі, прогрес)
│   ├── flatstitch-cli/        # bin: flatstitch
│   ├── flatstitch-launcher/   # bin: flatstitch-gui (Linux: вибір оболонки; Windows: запуск ui)
│   ├── flatstitch-gtk/        # bin: flatstitch-gtk   (тільки Linux)
│   ├── flatstitch-qt/         # bin: flatstitch-qt    (тільки Linux)
│   └── flatstitch-ui/         # bin: flatstitch-ui    (Linux fallback + основний на Windows)
├── locales/*.json             # перенесені без змін ключів
├── packaging/{deb,windows}/
└── tests/{fixtures,golden}/
```

Принцип: **уся поведінка поза віджетами живе в `flatstitch-app`** (модель налаштувань, список файлів, валідація, дефолтний шлях виводу, запуск/скасування, розбір результатів). Кожен інтерфейс — тонкий шар відображення. Це прибирає потрійне дублювання логіки, яке є у v1.1.0 (три окремі `FlatstitchWindow`/`FlatstitchApp`).

### 3.2. Чому окремі бінарники для GTK і Qt

Rust-бінарник, злінкований з GTK або Qt, не запуститься без цих бібліотек. Тому:

- `flatstitch-gui` (лаунчер) не має GUI-залежностей і завжди запускається;
- кожен інтерфейс — окремий виконуваний файл, що постачається окремим пакетом (§6.2);
- «доступність» тулкіта = бінарник існує **і** `flatstitch-<tk> --probe` завершується з кодом 0 за ≤ 3 с (перевіряє, що бібліотеки завантажились і дисплей відкривається). Це пряма заміна `_gtk_available()` / `_qt_available()`.

### 3.3. Рекомендований стек

| Задача | Рекомендація | Альтернатива / примітка |
|---|---|---|
| SIFT/ORB, warpAffine (cubic/linear/lanczos4/nearest), distanceTransform L2 mask 5, resize INTER_AREA | крейт `opencv` (біндинги OpenCV ≥ 4.5) | Чистий Rust не має зрілого SIFT; перехід на pure-Rust (напр. AKAZE з `rust-cv`) — поза обсягом v2.0, лише як дослідження |
| Матриці, Kabsch (SVD 2×2) | `nalgebra` | — |
| Bundle adjustment (least squares, Huber `f_scale=2.0`) | `levenberg-marquardt` (nalgebra) + Huber через IRLS | `argmin`; критерій — паритет результату (§8.2), не збіг методу TRF |
| Паралелізм пар (`--jobs`) | `rayon` (пул потоків замість процесів) | — |
| Читання PNG/JPEG/BMP/TIFF 8/16-біт | `image` + `tiff` | через OpenCV `imread(IMREAD_UNCHANGED)` для паритету — обрати одне й зафіксувати |
| Запис TIFF: LZW, Deflate, none, BigTIFF, ExtraSamples=2 (unassoc. alpha) | `tiff` (encoder, `new_big`) | перевірити сумісність з GIMP, Photoshop, libtiff `tiffinfo` |
| CLI | `clap` (derive) | довідка локалізується через i18n |
| Логи | `tracing` (+ вивід у GUI-журнал через канал) | — |
| Конфіг / шляхи | `serde_json`, `directories` | — |
| GTK-інтерфейс | `gtk4-rs` (GTK 4) | `gtk3-rs` архівований upstream — не використовувати для нового коду. GTK4 прийнятно виглядає на GNOME/Cinnamon/XFCE/MATE/Budgie |
| Qt-інтерфейс | `cxx-qt` (Qt 6, QML або Widgets) | Qt 5 через `cxx-qt` — якщо потрібна підтримка Ubuntu 22.04 без Qt6-пакетів |
| Універсальний інтерфейс (Linux fallback + Windows) | `egui`/`eframe` (MIT/Apache, без системних залежностей) | `Slint` (нативніший вигляд на Windows, але перевірити ліцензію) або `iced` |
| Пакування | `cargo-deb`; `cargo-wix` (WiX) для `.msi` | Inno Setup |

Остаточний вибір GUI-фреймворків фіксується на етапі 0 (§10) прототипом вікна з однаковою розкладкою.

---

## 4. Функціональні вимоги

### 4.1. Ядро (`flatstitch-core`)

Публічне API (орієнтовно):

```rust
pub struct StitchOptions {
    pub detector: Detector,            // Sift (типово) | Orb
    pub match_ratio: f32,              // 0.75
    pub reproj_thresh: f64,            // 3.0
    pub min_inliers: usize,            // 12
    pub max_features: usize,           // 8000
    pub downscale: f64,                // 1.0
    pub bundle_adjustment: bool,       // true
    pub sharpen_power: f32,            // 6.0
    pub interpolation: Interpolation,  // Cubic | Linear | Lanczos4 | Nearest
    pub compression: Compression,      // Lzw | Zlib | None
    pub background: Background,        // Transparent (типово) | White | Black
    pub auto_orient: bool,             // true
    pub ref_index: usize,              // 0
    pub jobs: usize,                   // кількість ядер
}

pub fn stitch(inputs: &[PathBuf], output: &Path, opts: &StitchOptions,
              progress: &dyn Progress, cancel: &CancelToken)
              -> Result<Vec<PathBuf>, StitchError>;
```

Вимоги (зберегти поведінку v1.1.0 дослівно):

- **F-1.** Модель — тільки жорстке перетворення (поворот + зсув, масштаб = 1). Гомографія заборонена.
- **F-2.** RANSAC: мінімальна вибірка 2 точки, адаптивна кількість ітерацій (confidence 0.999, max 3000), уточнення Kabsch по інлаєрах і повторна перевірка; детермінований seed (12345).
- **F-3.** Реєструються всі пари O(n²); ребро приймається при `num_inliers ≥ min_inliers`. Координати точок множаться на `downscale`.
- **F-4.** Компоненти зв'язності; для кожної групи — максимальне остовне дерево за кількістю інлаєрів, пози від локального референсу (перший індекс групи).
- **F-5.** Bundle adjustment по **всіх** ребрах групи (якщо > 2 тайлів): параметри (θ, tx, ty) на тайл, референс фіксований, до 200 точок на ребро з детермінованою підвибіркою (seed = `i * 100003 + j`), робастна функція Huber.
- **F-6.** Auto-orient: голосування за чвертями обертів, нічия → 0°, застосовується лише кратне 90°.
- **F-7.** Полотно: обхід кутів тайлів, `ceil(max-min)+1`; warp лише в межах bbox тайлу; маска — nearest; вага = `(dist/peak)^sharpen_power`, dist — L2 distance transform.
- **F-8.** Потокова обробка: у пам'яті одночасно лише полотно (f32 accum + f32 weight) і **один** тайл. Пікова пам'ять ≈ `W·H·(4C + 4 + [C+1])` + 1 тайл; оцінка виводиться в журнал до початку композиції.
- **F-9.** Вихід: обрізання до вмісту, округлення до вихідного dtype (u8/u16); прозорий фон → альфа-канал UNASSALPHA, під альфою = білий; white/black — без альфи. Попередження, якщо непокрито > 0.3 % пікселів (лише для непрозорого фону).
- **F-10.** Кілька незв'язних груп → `<stem>_part1.tiff`, `_part2…`; функція повертає список записаних файлів.
- **F-11.** Дефолтний вихід: `stitched.tiff` поруч із першим вхідним, потім `stitched_2.tiff`… — **ніколи** не перезаписувати мовчки.
- **F-12.** BigTIFF автоматично, якщо дані > 3.8 ГіБ.
- **F-13.** Вхідні формати: TIF/TIFF, PNG, JPG/JPEG, BMP; 8 і 16 біт; gray / RGB / RGBA (альфа вхідних тайлів відкидається, як зараз).
- **F-14 (нове).** Прогрес (етап, i/n) і скасування між тайлами/парами — потрібно для GUI без підпроцесу.
- **F-15 (нове).** Типізовані помилки (`StitchError`: мало зображень, немає збігів, I/O, нестача пам'яті) з локалізованим повідомленням.

### 4.2. CLI (`flatstitch`)

- **C-1.** Повна сумісність параметрів v1.1.0: `inputs…`, `-o/--output`, `--detector`, `--match-ratio`, `--reproj-thresh`, `--min-inliers`, `--max-features`, `--downscale`, `--no-bundle-adjust`, `--sharpen-power`, `--interpolation`, `--compression`, `--background`, `--no-auto-orient`, `--ref-index`, `--jobs`, `--lang`, `-v/--verbose`.
- **C-2.** Входи: файли, теки (нерекурсивно, за розширеннями), glob-шаблони (на Windows розгортати самостійно, бо cmd/PowerShell не розгортають); дедуплікація зі збереженням порядку.
- **C-3.** `--lang` визначається до побудови довідки (довідка вже локалізована).
- **C-4.** Рядок `__FLATSTITCH_WRITTEN__:<path>` у stdout зберегти для сумісності зі сторонніми скриптами.
- **C-5.** Коди виходу: 0 — успіх, 1 — помилка зшивання/вводу, 2 — помилка аргументів.

### 4.3. Графічний інтерфейс (спільні вимоги для GTK, Qt і універсального)

Функціонал має бути **ідентичним** у всіх трьох реалізаціях:

- **G-1.** Список файлів із мініатюрами (≈128×96), кнопки «Додати файли…», «Додати теку…», «Очистити», видалення окремого рядка, лічильник; drag-and-drop файлів і тек.
- **G-2.** Основні налаштування: детектор, фон, bundle adjustment, auto-orient. «Додатково»: downscale, min-inliers, sharpen-power, стиснення, інтерполяція, кількість потоків.
- **G-3.** Вибір мови (10 мов, назви рідною мовою), перемикання без перезапуску.
- **G-4.** Поле вихідного файлу з «Огляд…»; якщо порожнє — дефолтна назва за F-11.
- **G-5.** Кнопка «Зшити»: обробка у фоновому потоці, UI не блокується; прогрес-бар; **кнопка «Скасувати»** (нове).
- **G-6.** Вкладка «Журнал» (моноширинний, автопрокрутка) і вкладка «Результат»: список записаних файлів, превʼю результату (≈520×380, альфа на білому), «Відкрити теку».
- **G-7.** Діалоги помилок/попереджень (незв'язні групи, прогалини, мало файлів).
- **G-8.** Налаштування й мова зберігаються в конфіг (§4.5) і відновлюються під час запуску.
- **G-9.** Можливість відкрити файли, передані аргументами (`flatstitch-gui a.tif b.tif`) — для «Відкрити за допомогою».
- **G-10.** Масштабування HiDPI, клавіатурна навігація, мнемоніки кнопок.

### 4.4. Автовизначення оболонки (Linux) — `flatstitch-gui`

Перенести логіку `flatstitch_launcher.py` без змін семантики:

- **L-1.** Токени стільниці: `XDG_CURRENT_DESKTOP` (розділювач `:` або `;`), потім `XDG_SESSION_DESKTOP`, `DESKTOP_SESSION`; нижній регістр, без дублікатів, найконкретніший першим.
- **L-2.** Таблиці:
  - Qt: `kde, plasma, lxqt, deepin, dde` (перевіряються **першими**);
  - GTK: `gnome, gnome-classic, gnome-flashback, ubuntu, unity, x-cinnamon, cinnamon, xfce, mate, lxde, budgie, pantheon, endeavouros`;
  - інше (sway, i3, COSMIC, невідоме) → універсальний інтерфейс (заміна Tk).
- **L-3.** Перевизначення, перший збіг перемагає: `--gui gtk|qt|ui|auto` (а також `--gui=…`) → змінна `FLATSTITCH_GUI` → ключ `"gui"` у конфігу → `auto`. Значення `tk` приймається як синонім `ui` для зворотної сумісності.
- **L-4.** Ланцюжки відкату: gtk → qt → ui; qt → gtk → ui; ui → (немає).
- **L-5.** `flatstitch-gui --detect` друкує `<toolkit>  (<причина>)` і виходить; `FLATSTITCH_DEBUG=1` друкує вибір у stderr.
- **L-6.** Лаунчер робить `exec` (Unix) обраного бінарника з рештою аргументів; час від запуску до появи вікна ≤ 1.5 с на типовому ПК.
- **L-7.** Логіка вибору — чиста функція `choose(env, requested, available) -> (Toolkit, Reason)`, покрита unit-тестами на всі таблиці й ланцюжки.

Розширення таблиць допускається (наприклад, `cosmic` → `ui`, `lxqt` вже Qt), але кожна зміна документується в CHANGELOG.

### 4.5. Конфігурація

- **K-1.** Linux: `~/.config/flatstitch/config.json` (повага до `XDG_CONFIG_HOME`); Windows: `%APPDATA%\flatstitch\config.json`.
- **K-2.** Формат сумісний з v1.1.0: ключі `gui`, мова, налаштування (`detector`, `background`, `interpolation`, `compression`, `downscale`, `min_inliers`, `sharpen_power`, `jobs`, `bundle_adjustment`, `auto_orient`). Невідомі ключі зберігаються при записі; пошкоджений файл → дефолти без падіння.

### 4.6. Локалізація

- **I-1.** Мови: en, uk, es, fr, de, pt_BR, it, pl, zh_CN, ja. Каталоги `locales/*.json` переносяться **з тими самими ключами**; нові рядки (скасування, прогрес) додаються в усі 10 мов.
- **I-2.** Порядок визначення: явний вибір → `LC_ALL`/`LC_MESSAGES`/`LANG` (Linux) або мова інтерфейсу Windows (`GetUserDefaultUILanguage`) → en. Fallback ключа: мова → en → сам ключ.
- **I-3.** Іменовані плейсхолдери `{name}`; тест CI: усі каталоги мають однаковий набір ключів і плейсхолдерів.

---

## 5. Платформа Windows

- **W-1.** Windows 10 22H2+ та 11, x64 (arm64 — опційно, якщо OpenCV збирається).
- **W-2.** GUI за замовчуванням — `flatstitch-ui`; `flatstitch-gui.exe` на Windows просто запускає його (параметр `--gui` приймається, але gtk/qt недоступні → попередження й `ui`). Бінарник GUI — підсистема `windows` (без консольного вікна); `flatstitch.exe` — консольний.
- **W-3.** OpenCV лінкується **статично** (vcpkg, triplet `x64-windows-static`) — без DLL поруч; або DLL поруч у теці програми, якщо статична збірка неможлива (рішення на етапі 0).
- **W-4.** Інсталятор `.msi`: Program Files, ярлик у меню «Пуск» (опційно — на робочому столі), додавання `flatstitch.exe` до `PATH` (опція), «Відкрити за допомогою» для TIFF/PNG/JPEG, коректне видалення; іконка з `icon/flatstitch.svg` → `.ico` (16–256 px).
- **W-5.** Portable `.zip` без інсталяції.
- **W-6.** Довгі шляхи (>260 символів) і Unicode у шляхах (кирилиця, CJK) — обов'язково підтримуються.
- **W-7.** Підпис коду (Authenticode) — опційно, якщо буде сертифікат; без нього — описати попередження SmartScreen у README.

---

## 6. Платформа Linux і пакет .deb

### 6.1. Цілі

- Debian 12, Ubuntu 22.04 / 24.04, Linux Mint 21+; amd64 (arm64 — опційно).
- Збирання окремо під кожен базовий дистрибутив у CI (через різні версії `libopencv*`, GTK4, Qt6), або статичне лінкування OpenCV для єдиного пакета — рішення на етапі 0.

### 6.2. Розбиття на пакети (зберігає Recommends/Suggests-модель v1.1.0)

| Пакет | Вміст | Залежності |
|---|---|---|
| `flatstitch` | `/usr/bin/flatstitch`, `/usr/bin/flatstitch-gui` (лаунчер), `/usr/lib/flatstitch/flatstitch-ui`, `.desktop`, іконки hicolor (16…512 + scalable), man-сторінки, документація | `${shlibs:Depends}` (OpenCV, якщо динамічно); **Recommends:** `flatstitch-gtk`; **Suggests:** `flatstitch-qt` |
| `flatstitch-gtk` | `/usr/lib/flatstitch/flatstitch-gtk` | `flatstitch (= ${binary:Version})`, `libgtk-4-1` |
| `flatstitch-qt` | `/usr/lib/flatstitch/flatstitch-qt` | `flatstitch (= ${binary:Version})`, Qt6 (`libqt6core6`, `libqt6gui6`, `libqt6widgets6` / QML) |

Так `apt install flatstitch` на GNOME-системі автоматично підтягне GTK-інтерфейс, а на KDE користувач може доставити `flatstitch-qt`; без жодного з них працює `flatstitch-ui`.

### 6.3. Вимоги до пакета

- **D-1.** Жодного venv, pip чи мережі в `postinst`; maintainer-скрипти — лише оновлення кешу іконок/меню (або тригери dpkg).
- **D-2.** Оновлення з 1.x: `Replaces/Breaks: flatstitch (<< 2.0)`; `preinst`/`postinst` прибирають `/opt/flatstitch` (зокрема старий `venv`).
- **D-3.** `.desktop`: `Exec=flatstitch-gui %F`, `MimeType=image/tiff;image/png;image/jpeg;image/bmp;`, локалізовані `GenericName`/`Comment`/`Keywords` з v1.1.0.
- **D-4.** `lintian` без помилок; `md5sums`, `copyright` (MIT), `changelog.Debian.gz`.
- **D-5.** Встановлення ≤ 10 с, розмір основного пакета ≤ 30 МБ.
- **D-6.** Опційно (поза обов'язковим обсягом): AppImage/Flatpak для інших дистрибутивів.

---

## 7. Нефункціональні вимоги

- **N-1. Продуктивність.** На еталонному наборі (§8.1) загальний час ≤ часу Python-версії з `--jobs` = кількість ядер; ціль — у 1.5–3 рази швидше на етапі реєстрації пар.
- **N-2. Пам'ять.** Пік ≤ 110 % від Python-версії; масштабування за F-8 (не залежить від кількості тайлів).
- **N-3. Надійність.** Жодних `unwrap()`/`panic!` на шляху обробки даних користувача; паніка у фоновому потоці GUI перехоплюється й показується як помилка.
- **N-4. Безпека.** `#![forbid(unsafe_code)]` у власних крейтах (окрім FFI-обгорток, якщо знадобляться); `cargo audit` та `cargo deny` (ліцензії) у CI.
- **N-5. Якість коду.** `cargo fmt`, `cargo clippy -D warnings`; документація публічного API ядра (`cargo doc`).
- **N-6. Ліцензія.** MIT; усі залежності сумісні з MIT (перевіряє `cargo deny`). Окремо перевірити ліцензії GUI-фреймворку та OpenCV-збірки (Apache-2.0 для 4.5+).

---

## 8. Тестування та критерії приймання

### 8.1. Тестові дані

- Набір фікстур у `tests/fixtures/`: 2, 4, 9 тайлів; 8-біт RGB, 16-біт gray, RGBA; тайл, повернутий на 90° і 180°; набір із двома незв'язними групами; великий синтетичний набір для перевірки пам'яті/BigTIFF (генерується скриптом, не зберігається в git).
- **Еталони** (`tests/golden/`): пози, розмір полотна й вихідні TIFF, отримані Python-версією v1.1.0 з тими самими параметрами.

### 8.2. Критерії паритету з v1.1.0

- **T-1.** Ті самі ребра (пари з `num_inliers ≥ min_inliers`) і ті самі групи.
- **T-2.** Пози після bundle adjustment: |Δθ| ≤ 0.01°, |Δt| ≤ 0.1 px; розмір полотна ±1 px.
- **T-3.** Вихідне зображення: PSNR ≥ 45 дБ відносно еталону на перекритій області; маска покриття збігається ≥ 99.9 %.
- **T-4.** TIFF-теги: dtype, кількість каналів, Photometric, ExtraSamples, Compression, BigTIFF — збігаються; файл відкривається в GIMP, `tiffinfo`, Windows Photos.
- **T-5.** Auto-orient і `_partN` поводяться як у v1.1.0.

### 8.3. Інші тести

- Unit: Kabsch, RANSAC на синтетичних точках із викидами, union-find, остовне дерево, auto-orient, `default_output_path`, лаунчер (усі токени стільниць, ланцюжки відкату, пріоритет перевизначень), i18n (повнота ключів).
- CLI: snapshot-тести довідки на 10 мовах, коди виходу.
- GUI: smoke-тест кожного інтерфейсу (`--probe`, запуск під Xvfb на Linux, запуск на Windows runner).
- Пакети: встановлення/оновлення з 1.1.0/видалення `.deb` у контейнерах Debian 12 і Ubuntu 22.04/24.04; `.msi` — install/uninstall на Windows runner.
- Ручна перевірка автовибору на GNOME, Cinnamon, XFCE, KDE Plasma, LXQt, sway.

### 8.4. Приймання

Проєкт приймається, коли: виконано всі F-, C-, G-, L-, K-, I-, W-, D- вимоги; пройдено T-1…T-5 на всіх фікстурах; CI зелений на Linux і Windows; README (en/uk) оновлено; опубліковано GitHub Release v2.0.0 з `.deb` (×3 пакети), `.msi`, `.zip` і контрольними сумами SHA-256.

---

## 9. CI/CD

- GitHub Actions: матриця `ubuntu-22.04`, `ubuntu-24.04`, `debian:12` (контейнер), `windows-latest`.
- Кроки: fmt → clippy → тести → тести паритету (з кешованими еталонами) → збирання пакетів → `lintian` → артефакти.
- Реліз за тегом `v*`: автоматичне створення GitHub Release з усіма пакетами (замінює ручну процедуру з `GITHUB.uk.md`).
- Бенчмарки (`criterion`) на еталонному наборі — звіт у артефактах, без блокування.

---

## 10. Етапи робіт

| № | Етап | Результат | Орієнтовно |
|---|---|---|---|
| 0 | Дослідження і прототипи | Рішення: GUI-фреймворки (GTK4 / cxx-qt / egui), статичне чи динамічне лінкування OpenCV, читання зображень; прототип вікна в кожному тулкіті; еталони з Python v1.1.0 | 1–2 тиж. |
| 1 | Ядро | `flatstitch-core` + `flatstitch-i18n`, паритет T-1…T-5 | 3–4 тиж. |
| 2 | CLI | `flatstitch-cli`, повна сумісність параметрів, Linux + Windows | 1 тиж. |
| 3 | Спільна логіка GUI + універсальний інтерфейс | `flatstitch-app`, `flatstitch-ui`, прогрес/скасування | 2–3 тиж. |
| 4 | Нативні інтерфейси Linux + лаунчер | `flatstitch-gtk`, `flatstitch-qt`, `flatstitch-gui` з автовибором | 3–4 тиж. |
| 5 | Пакування | 3 `.deb`, `.msi`, `.zip`, міграція з 1.x | 1–2 тиж. |
| 6 | Тестування, документація, реліз | CI, README en/uk, CHANGELOG, Release v2.0.0 | 1–2 тиж. |

Етапи 2 і 3 можна вести паралельно після етапу 1. Python-версія 1.1.x підтримується (лише виправлення) до виходу 2.0.0.

---

## 11. Ризики

| Ризик | Вплив | Захід |
|---|---|---|
| Збирання OpenCV (крейт `opencv`) під Windows і різні дистрибутиви | Затримка етапів 1, 5 | Етап 0: робочий CI для обох ОС ще до ядра; vcpkg-кеш |
| Відмінності чисельної оптимізації (TRF у SciPy vs LM/IRLS) | Невеликі розбіжності поз | Допуски T-2; при перевищенні — реалізувати trust-region з Huber вручну |
| `gtk3-rs` архівований → перехід на GTK4 | Інший вигляд на старих GTK3-стільницях | GTK4 тестується на Cinnamon/XFCE/MATE; якщо неприйнятно — зафіксувати виняток у ТЗ |
| Qt6 відсутній у старих дистрибутивах | `flatstitch-qt` недоступний | Відкат на GTK/ui за L-4; опційна збірка під Qt5 |
| Різні версії `libopencv` між Debian/Ubuntu | Окремі `.deb` під кожен дистрибутив | Статичне лінкування або матриця збірок |
| Ліцензія GUI-фреймворку (Slint тощо) | Юридичні обмеження | `cargo deny`; за замовчуванням MIT/Apache-фреймворки |

---

## 12. Поза обсягом v2.0

- macOS (архітектура не повинна її виключати; `flatstitch-ui` має працювати).
- Нові алгоритми (гомографія, корекція експозиції, seam-cut).
- Pure-Rust заміна OpenCV.
- Flatpak/Snap/AppImage (опційно після релізу).

---

## 13. Глосарій

- **Тайл** — один скан-фрагмент.
- **Жорстке перетворення** — поворот + зсув без масштабу та перспективи.
- **Bundle adjustment** — глобальне уточнення поз усіх тайлів одночасно по всіх парах.
- **Тулкіт / графічна оболонка** — бібліотека інтерфейсу (GTK, Qt, egui).
- **Паритет** — збіг результату Rust-версії з Python v1.1.0 у межах допусків §8.2.

---

## 14. Журнал рішень і стан виконання

| Дата | Рішення / стан |
|---|---|
| 2026-12-20 | **Читання зображень** — через OpenCV `imdecode(IMREAD_UNCHANGED)` з байтів, прочитаних Rust (`std::fs::read`): паритет із v1.1.0 і коректні не-ASCII шляхи на Windows. `image` не використовується. |
| 2026-12-20 | **Запис TIFF** — власний записувач (`flatstitch-core::tiff_out`): classic/BigTIFF, LZW (`weezl`), Deflate (`flate2`), ExtraSamples = 2; смуги ~256 КБ стискаються паралельно (як у `tifffile`). Крейт `tiff` — лише в тестах для читання. |
| 2026-12-20 | **Пошук ознак — послідовно по тайлах**: піраміда SIFT у рази більша за тайл, паралельна обробка тайлів множила б пікову пам'ять (N-2). Пари, змішування і стискання — паралельно (`rayon`). |
| 2026-12-20 | **Етап 1 (ядро) виконано**: T-1…T-5 проходять на всіх 6 фікстурах (макс. відхилення поз 0.0047° / 0.031 px; PSNR 48.7–58.1 дБ; збіг маски ≥ 99.996 %). Тест: `cargo test -p flatstitch-core --release --test parity_pipeline -- --nocapture`. |
| 2026-12-20 | **Етап 2 (CLI) виконано**: усі параметри C-1, розгортання тек/шаблонів C-2, `--lang` до довідки C-3, маркер `__FLATSTITCH_WRITTEN__` C-4, коди виходу 0/1/2 C-5. |
| 2026-12-20 | **N-1 (вирішено): OpenCV 5.0.0, статично.** У системній OpenCV 4.6 і в 4.12 SIFT майже не паралелиться (0.55–0.70 с на 8 Мп проти 0.19 с у 5.0). Тепер `packaging/opencv/build-opencv.sh` збирає мінімальну статичну OpenCV 5.0.0 (core, imgproc, imgcodecs, flann, features; вбудовані PNG/JPEG/TIFF/zlib; IPP ICV; pthreads) у `.opencv/` (≈1 хв на 28 ядрах), а `.cargo/config.toml` спрямовує на неї крейт `opencv` 0.102, тож далі достатньо `cargo build`. Бінарник не залежить від `libopencv*`. Результат: 8 Мп × 4 — 2.24 с проти 3.25 с у Python (пам'ять 95 %); фікстури — у 2.5× швидше (пам'ять 68–77 %); PSNR до еталону 49.5–78.4 дБ. Версію зафіксовано як у Python-еталоні (5.0.0); перехід на 5.1 — окремим рішенням з перегенерацією еталонів. Ліцензії: OpenCV — Apache-2.0, IPP ICV — Intel Simplified Software License (дозволяє поширення, як у колесах opencv-python) — врахувати в `cargo deny`/документації пакетів (N-6). |
