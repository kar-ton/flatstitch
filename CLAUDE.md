# flatstitch

Програма для зшивання пласких сканів у один TIFF: CLI і графічний інтерфейс, Linux і Windows, Rust + статичний OpenCV 5. Автор: kar_ton. Відповідай українською.

## Головні документи

1. `docs/TZ_2.1.uk.md` — чинне ТЗ. Коди вимог: К (дефекти), Ш (швидкодія), Я (якість), О (довідка й оновлення), П (приймання).
2. `docs/TASKS_2.1.uk.md` — завдання за етапами. Виконуй лише той етап, який названо в запиті.
3. `docs/TZ_RUST_PORT.uk.md` — старе ТЗ. Якщо суперечить чинному, діє чинне. **Не повертай поведінку Python 1.1.0 заради збігу з нею.**

## Де що лежить

- `crates/flatstitch-core` — уся обробка: `pipeline.rs` (порядок стадій), `features.rs`, `register.rs`, `ransac.rs`, `bundle.rs`, `compositor.rs`, `tiff_out.rs`.
- `crates/flatstitch-cli` — параметри командного рядка.
- `crates/flatstitch-app` — спільна логіка вікон; `-ui`, `-gtk`, `-qt` — самі вікна.
- `flatstitch/` і `deb/` — стара версія на Python. Код там не змінюй. Виняток — `flatstitch/locales/*.json`: ці переклади використовує й Rust.
- `tests/bench` — набори й перевірки ТЗ 2.1.
- `docs/prototype` — код для вимірів. Бери з нього ідеї, не копіюй у програму.

## Підготовка (один раз)

```bash
sh packaging/ci/install-linux-deps.sh        # системні пакети, потрібен sudo
bash packaging/opencv/build-opencv.sh        # статичний OpenCV у .opencv/, довго
python3 -m venv .venv && .venv/bin/pip install -r tests/tools/requirements.txt
.venv/bin/python tests/tools/gen_fixtures.py
.venv/bin/python tests/tools/make_golden.py
.venv/bin/python tests/bench/gen_sets.py     # близько 0,5 ГБ у target/bench-sets
```

## Щоденні команди

```bash
cargo build --release -p flatstitch-cli
cargo build --release -p flatstitch-core --example poses
cargo test --release -p flatstitch-core
.venv/bin/python tests/bench/check_defects.py          # К-1…К-5, Ш-7, Я-1, Я-3, П-9
.venv/bin/python tests/bench/check_accuracy.py         # П-1, точність
.venv/bin/python tests/bench/run_bench.py --no-limits  # час і памʼять
```

Перед завершенням етапу:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --release --locked
```

До оптимізації `s30` триває понад 6 хвилин, а `s600` потребує понад 6 ГБ памʼяті. `run_bench.py` зупиняє процес на 4 ГБ; не запускай програму на `s600` напряму.

## Правила

- Один етап — одна гілка й один pull request. Не додавай змін з інших етапів.
- Спершу тест, який падає, потім виправлення.
- **Не послаблюй пороги, не вимикай і не видаляй тести, щоб отримати зелений результат.** Якщо поріг недосяжний, зупинись і поясни.
- Кожне твердження про швидкість підтверджуй числами до і після з тієї самої машини.
- Без `unwrap()`, `expect()` і `panic!` на шляху обробки файлів користувача.
- `unsafe` — лише в `crates/flatstitch-simd`, із запасною версією без AVX2 і тестом на однаковий результат.
- Нова залежність: ліцензія, сумісна з MIT, і перевірка `cargo deny`.
- Новий текст для користувача додавай у всі 10 файлів `flatstitch/locales/*.json`; тест `flatstitch-i18n` це перевіряє.
- Код має збиратися й під Windows (MSVC). Для системних функцій Linux передбач інший шлях.
- Не роби push, теги й релізи без прямого прохання.
