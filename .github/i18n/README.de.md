<p align="center">
  <img src="../../banner.jpg" alt="Chro – Füttere dein Wissen, erschaffe parallel" width="100%">
</p>

<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../../apps/desktop/assets/logo/logo_chro_invert_symbol.png">
  <source media="(prefers-color-scheme: light)" srcset="../../apps/desktop/assets/logo/logo_chro_symbol.png">
  <img alt="Chro" src="../../apps/desktop/assets/logo/logo_chro_symbol.png" width="50">
</picture>

# Chro

**Deine Ideen laufen parallel.**

Local-first AI-Workspace zur Orchestrierung von Coding-Agents.<br/>
Starte Agenten parallel in isolierten Worktrees, verfolge Diffs live und merge nur die Änderungen, die du freigibst.

[![Check](https://github.com/n-asuy/chro/actions/workflows/check.yml/badge.svg)](https://github.com/n-asuy/chro/actions/workflows/check.yml)
[![License](https://img.shields.io/badge/License-see_LICENSE.md-blue.svg)](../../LICENSE.md)

[Website](https://chro-ai.com) · [Download](https://github.com/n-asuy/chro/releases/latest) · [Sicherheit](../../SECURITY.md)

**[English](../../README.md) | [日本語](README.ja.md) | [简体中文](README.zh-CN.md) | [한국어](README.ko.md) | [Español](README.es.md) | [Français](README.fr.md) | [Português](README.pt-BR.md) | [Tiếng Việt](README.vi.md) | Deutsch**

</div>

## Was ist Chro?

Chro is a serial experiment. Jedes Release prüft eine Hypothese darüber, wie Menschen Agenten steuern. Wir behalten, was trägt, mustern aus, was nicht trägt, und halten beides im [Changelog](../../CHANGELOG.md) fest. Deine Dateien und dein Verlauf sind nie Teil des Experiments.

Chro ist ein Workspace, in dem du Coding-Agents parallel laufen lässt und entscheidest, was ihre Arbeit wert ist. Du beschreibst das gewünschte Ergebnis, Agenten arbeiten in isolierten Git-Worktrees, und ihre Änderungen kommen als Live-Diffs zurück. Nichts erreicht deinen Branch, bevor du es freigibst.

Chro funktioniert mit den Agent-Abos, die du bereits hast (**Claude Code**, **Codex**), und behält alles auf deinem Rechner: deine Notizen, deine Repositories, deine Historie.

## Designprinzipien

Chro hat eine klare Haltung. Das sind die Überzeugungen dahinter.

### Agenten editieren, du entscheidest

Chro ist kein Editor und konkurriert nicht mit deiner IDE. In Chro besteht die menschliche Arbeit darin, Agenten zu steuern, ihre Ergebnisse zu prüfen und das Wissen zu kuratieren, aus dem sie schöpfen. Dateien von Hand zu bearbeiten ist die Ausnahme, nicht die Prämisse. Jede Designentscheidung unten folgt aus dieser Umkehrung.

### Die Arbeitseinheit ist die Session, nicht die Datei

Eine IDE stellt den Dateibaum an die erste Stelle, weil Dateien das sind, worauf du operierst. In Chro ist das primäre Objekt die laufende Session, deshalb liest sich der Bildschirm von links nach rechts als *wer → Dialog → Belege*:

- **Links: wer arbeitet.** Sessions und Agenten über alle Projekte hinweg. Das ist die Navigation, die du am häufigsten berührst, deshalb bekommt sie die primäre Position.
- **Mitte: der Dialog.** Das Gespräch mit dem Agenten ist die Arbeit selbst, kein Nebenkanal.
- **Rechts: die Belege.** Dateien, Suche und Git leben in einem gemeinsamen Inspektions-Dock. Du greifst danach, um zu verifizieren, was ein Agent getan hat, nicht als Ausgangspunkt der Arbeit.

### Sandboxes gehören den Agenten, der kanonische Branch gehört dir

Jeder Agent läuft in einem wegwerfbaren Worktree, sodass dein Branch unangetastet bleibt, während beliebig viele Agenten gleichzeitig arbeiten. Diese Unterscheidung ist ein Ausführungsdetail und darf nicht in dein mentales Modell durchsickern:

- **Du betrittst eine Sandbox zum Review**, vor allem über Diffs und Commits. Sie ist eine Oberfläche, auf der überwiegend gelesen wird.
- **Alles, was du selbst verfasst, landet auf der kanonischen Seite**: Notizen, Dokumente, strukturierte Ansichten (`.cbase`), Diagramme. Eine Notiz zu schreiben sollte nie die Entscheidung erfordern, zu welchem Worktree sie gehört.

### Wissen sind Dateien unter Versionskontrolle

Dein Kontext besteht aus einfachen Dateien in einem Git-Repository: Markdown-Notizen, Frontmatter, strukturierte Ansichten, Diagramme. Kein proprietäres Silo, kein Exportschritt. Genau das macht das Wissen dauerhaft (es wird versioniert wie Code), portabel (es lässt sich klonen wie Code) und nützlich (Agenten lesen es genauso wie du).

### Nichts landet ohne Zustimmung

Agenten schlagen vor, du entscheidest. Sensible Befehle und Dateioperationen warten hinter Freigabeschritten, Diffs sind sichtbar, während der Agent noch läuft, und Mergen ist immer ein expliziter Akt. Parallelität ist nur deshalb sicher, weil jedes Ergebnis bis zum Review in Quarantäne bleibt.

## Funktionen

- **Parallele Agent-Orchestrierung**: starte mehrere Agenten aus einer einzigen Aufgabe. Jeder bekommt seine eigene Worktree-Sandbox und eine Timeline in Echtzeit.
- **Worktree-Isolation**: jeder Agent läuft in einem dedizierten Git-Worktree, sodass dein Branch bis zum Merge geschützt bleibt.
- **Local-first-Wissen**: deine Ideen, Notizen und Recherchen bleiben als Dateien in deinem Besitz und prägen, wie Agenten denken.
- **Vereinheitlichtes Review**: die Commits, Logs und Diffs aller Agenten an einem Ort.
- **Freigabeschritte**: ausdrückliche Freigabe, bevor Agenten sensible Befehle oder Dateioperationen ausführen.
- **Integrierter Git-Workflow**: vollständiger Diff- und PR-Workflow, ohne die App zu verlassen.

## Erste Schritte

### Desktop-App

Herunterladen und installieren, während der Beta kostenlos. Funktioniert mit deinem Claude Code / Codex-Abonnement.

| Plattform | Link |
|-----------|------|
| macOS (Apple Silicon) | [.dmg herunterladen](https://github.com/n-asuy/chro/releases/latest) |
| macOS (Intel) | [.dmg herunterladen](https://github.com/n-asuy/chro/releases/latest) |
| Windows | [.exe herunterladen](https://github.com/n-asuy/chro/releases/latest) |

### CLI (headless local server)

The npm CLI runs the local server and provides operator commands. Use the
native GPUI desktop for the workspace UI.

```bash
npx @chro-ai/cli                # Start the headless local server
```

```bash
npx @chro-ai/cli session list
npx @chro-ai/cli session new --prompt "Add unit tests for auth"
npx @chro-ai/cli session show <id>
npx @chro-ai/cli session read <id>
npx @chro-ai/cli session merge <id>
```

Führe `npx @chro-ai/cli --help` für die vollständige Befehlsreferenz aus.

## Schnellstart

### 1. Projekt öffnen

Starte Chro und öffne ein beliebiges Git-Repository als Workspace. Deine lokalen Dateien werden zum Wissenskontext für die Agenten.

### 2. Aufgabe erstellen

Starte eine neue Session und beschreibe, was du möchtest: ein Feature, einen Bugfix oder ein Refactoring. Hänge bei Bedarf Notizen oder Dateien als zusätzlichen Kontext an.

### 3. Agents starten

Weise der Aufgabe einen oder mehrere Agents zu. Jeder Agent startet in seinem eigenen Git-Worktree und beginnt sofort zu arbeiten. Verfolge den Fortschritt in Echtzeit über die Timeline.

### 4. Überprüfen und mergen

Gehe die Commits und Diffs jedes Agenten durch. Gib die gewünschten Teile frei, verwerfe den Rest und merge alles, ohne Chro zu verlassen.

## Architektur

```
apps/
  desktop/   → Native Rust + GPUI desktop (Cargo package: app)
    packaging/ → Icons, entitlements, installer and updater public key
  api/       → Independent Cloudflare Worker (excluded from Cargo workspace)
  cli/       → npm distribution and operator command wrapper
  ios/       → Native iOS client
crates/      → Shared Rust services, views, embedded server, CLI and parity harness
```

The GPUI desktop re-executes its own executable in an authenticated headless
mode for the embedded backend. The desktop and backend share the root Cargo
workspace and lockfile. Native editor, chat, terminal and browser views use
GPUI; SQLite and SQLx persist local data.

## Entwicklung

The Rust workspace uses the pinned toolchain in `rust-toolchain.toml`.
See [the desktop guide](../../apps/desktop/README.md) for startup and
[AGENTS.md](../../AGENTS.md) for the Spark build and test workflow.

```bash
opdev ~/.claude/skills/macos-cross/build.sh build -p app --profile preview --locked
opdev bash scripts/speech-cross-build.sh test --workspace --all-targets --locked
opdev bash scripts/speech-cross-build.sh clippy --workspace --all-targets --locked -- -D warnings
```

Full workspace tests include the speech engine and require the CMake-enabled
speech cross-build wrapper described in AGENTS.md. Commit before each build.
The root workspace excludes `apps/api`; JavaScript tooling and iOS retain
separate checks.

## Sicherheit und Datenschutz

Chro ist von Grund auf local-first. Dein Wissen, deine Notizen und dein Code bleiben auf deinem Rechner. Agenten laufen in isolierten Worktrees mit expliziten Freigaben, und ohne deine Zustimmung gelangt nichts in deinen Hauptbranch. Chro ist nicht mit Anthropic verbunden. Siehe [SECURITY.md](../../SECURITY.md) für Schwachstellenmeldungen.

## Lizenz

Siehe [LICENSE](../../LICENSE.md) für Details.
