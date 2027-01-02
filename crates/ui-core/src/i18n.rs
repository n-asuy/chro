//! Typed English/Japanese messages and locale-aware formatters.
//!
//! Message keys are enums rather than strings, so adding a catalog entry
//! without both translations fails at compile time. English is the stable
//! fallback, matching the pinned renderer's language provider.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Locale {
    #[default]
    En,
    Ja,
}

include!(concat!(env!("OUT_DIR"), "/i18n_catalog.rs"));

impl Locale {
    pub fn from_language_tag(tag: &str) -> Self {
        let tag = tag.trim();
        if tag.eq_ignore_ascii_case("ja")
            || tag.get(..3).is_some_and(|prefix| {
                prefix.eq_ignore_ascii_case("ja-") || prefix.eq_ignore_ascii_case("ja_")
            })
        {
            Self::Ja
        } else {
            Self::En
        }
    }

    pub const fn language_tag(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Ja => "ja",
        }
    }

    pub const fn text(self, key: MessageKey) -> &'static str {
        match self {
            Self::En => english(key),
            Self::Ja => japanese(key),
        }
    }

    /// Pinned renderer catalog plus recovery, session, workspace, and tab navigation copy.
    pub const fn original_text(self, key: TranslationKey) -> &'static str {
        original_text(self, key)
    }

    pub fn format(self, key: MessageKey, replacements: &[(&str, &str)]) -> String {
        replace(self.text(key), replacements)
    }

    pub fn format_count(self, key: CountMessageKey, count: usize) -> String {
        let template = match (self, key, count) {
            (Self::En, CountMessageKey::QueueItems, 1) => "1 item in queue",
            (Self::En, CountMessageKey::QueueItems, _) => "{count} items in queue",
            (Self::Ja, CountMessageKey::QueueItems, _) => "キューに{count}件",
            (Self::En, CountMessageKey::SelectedItems, 1) => "1 item selected",
            (Self::En, CountMessageKey::SelectedItems, _) => "{count} items selected",
            (Self::Ja, CountMessageKey::SelectedItems, _) => "{count}件選択中",
            (Self::En, CountMessageKey::DeletedDirectories, 1) => "Deleted 1 directory.",
            (Self::En, CountMessageKey::DeletedDirectories, _) => "Deleted {count} directories.",
            (Self::Ja, CountMessageKey::DeletedDirectories, _) => {
                "{count}個のディレクトリを削除しました。"
            }
            (Self::En, CountMessageKey::ConflictedFiles, 1) => "1 file",
            (Self::En, CountMessageKey::ConflictedFiles, _) => "{count} files",
            (Self::Ja, CountMessageKey::ConflictedFiles, _) => "{count}件のファイル",
        };
        replace(template, &[("count", &count.to_string())])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CountMessageKey {
    QueueItems,
    SelectedItems,
    DeletedDirectories,
    ConflictedFiles,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageKey {
    SettingsGeneral,
    SettingsAppearance,
    SettingsWorkspace,
    SettingsEditor,
    SettingsNotifications,
    SettingsMcp,
    SettingsAgents,
    SettingsDeveloper,
    LanguageTitle,
    LanguageDescription,
    HiddenFilesTitle,
    HiddenFilesDescription,
    AnalyticsTitle,
    AnalyticsDescription,
    AppVersion,
    NotificationsDescription,
    NotificationsEnabledTitle,
    NotificationsEnabledDescription,
    NotificationsTaskCompleteTitle,
    NotificationsTaskCompleteDescription,
    NotificationsInputNeededTitle,
    NotificationsInputNeededDescription,
    AppearanceSystem,
    AppearanceLight,
    AppearanceDark,
    AppearanceThemeDescription,
    EditorFontSize,
    EditorFontSizeDescription,
    EditorLineHeight,
    EditorLineHeightDescription,
    SavePreferencesError,
    SaveNotificationsError,
    SaveEditorError,
    RelativeJustNow,
    FileTreeItems,
    FileTreeRename,
    SourceControlUpToDate,
    FileTreeCrossRootMove,
    OnboardingAgentTitle,
    OnboardingAgentSubtitle,
    OnboardingCapabilitiesTitle,
    OnboardingCapabilitiesSubtitle,
    OnboardingSkillTitle,
    OnboardingSkillDescription,
    OnboardingCommandTitle,
    OnboardingCommandDescription,
    OnboardingCapabilitiesHint,
    OnboardingSetUpAndContinue,
    OnboardingThemeTitle,
    OnboardingThemeSubtitle,
    OnboardingWorkspaceTitle,
    OnboardingWorkspaceSubtitle,
    OnboardingWelcomeTitle,
    OnboardingWelcomeDescription,
    OnboardingGetStarted,
    OnboardingAlreadyConfigured,
    OnboardingClose,
    OnboardingToolsSection,
    OnboardingAgentSection,
    OnboardingInstallHelp,
    OnboardingRetry,
    OnboardingVersionControl,
    OnboardingInstalled,
    OnboardingNotInstalled,
    OnboardingInstallGuide,
    OnboardingThemeHint,
    OnboardingOpeningProject,
    OnboardingOpenFolder,
    OnboardingOpenFolderDescription,
    OnboardingWorktreeHint,
    OnboardingBack,
    OnboardingSkip,
    OnboardingSaving,
    OnboardingContinue,
    OnboardingFinishHint,
    OnboardingDeveloperTitle,
    OnboardingDeveloperCompleted,
    OnboardingDeveloperIncomplete,
    OnboardingRunAgain,
    OnboardingResetAndRun,
    MediaViewerReset,
    ApprovalQuestion,
    ApprovalTimedOut,
    ApprovalSkipped,
    ApprovalError,
    ApprovalAnswered,
    ApprovalWaiting,
    ApprovalInterrupted,
    ApprovalAsking,
    ApprovalSubmit,
    ApprovalRequired,
    TerminalTitle,
    TerminalFindPlaceholder,
    TerminalStop,
    TerminalRestart,
    TerminalStarting,
    TerminalReady,
    TerminalExited,
    TerminalError,
    TerminalNoResults,
    ConversationSelectAll,
    WorktreeFilterAllProjects,
    WorktreeFilterFinishedOnly,
    WorktreeFilterEmpty,
    WorktreeActivityFinished,
    WorktreeActivityActive,
    WorktreeActivityUnknown,
}

impl MessageKey {
    pub const ALL: &'static [Self] = &[
        Self::SettingsGeneral,
        Self::SettingsAppearance,
        Self::SettingsWorkspace,
        Self::SettingsEditor,
        Self::SettingsNotifications,
        Self::SettingsMcp,
        Self::SettingsAgents,
        Self::SettingsDeveloper,
        Self::LanguageTitle,
        Self::LanguageDescription,
        Self::HiddenFilesTitle,
        Self::HiddenFilesDescription,
        Self::AnalyticsTitle,
        Self::AnalyticsDescription,
        Self::AppVersion,
        Self::NotificationsDescription,
        Self::NotificationsEnabledTitle,
        Self::NotificationsEnabledDescription,
        Self::NotificationsTaskCompleteTitle,
        Self::NotificationsTaskCompleteDescription,
        Self::NotificationsInputNeededTitle,
        Self::NotificationsInputNeededDescription,
        Self::AppearanceSystem,
        Self::AppearanceLight,
        Self::AppearanceDark,
        Self::AppearanceThemeDescription,
        Self::EditorFontSize,
        Self::EditorFontSizeDescription,
        Self::EditorLineHeight,
        Self::EditorLineHeightDescription,
        Self::SavePreferencesError,
        Self::SaveNotificationsError,
        Self::SaveEditorError,
        Self::RelativeJustNow,
        Self::FileTreeItems,
        Self::FileTreeRename,
        Self::SourceControlUpToDate,
        Self::FileTreeCrossRootMove,
        Self::OnboardingAgentTitle,
        Self::OnboardingAgentSubtitle,
        Self::OnboardingCapabilitiesTitle,
        Self::OnboardingCapabilitiesSubtitle,
        Self::OnboardingSkillTitle,
        Self::OnboardingSkillDescription,
        Self::OnboardingCommandTitle,
        Self::OnboardingCommandDescription,
        Self::OnboardingCapabilitiesHint,
        Self::OnboardingSetUpAndContinue,
        Self::OnboardingThemeTitle,
        Self::OnboardingThemeSubtitle,
        Self::OnboardingWorkspaceTitle,
        Self::OnboardingWorkspaceSubtitle,
        Self::OnboardingWelcomeTitle,
        Self::OnboardingWelcomeDescription,
        Self::OnboardingGetStarted,
        Self::OnboardingAlreadyConfigured,
        Self::OnboardingClose,
        Self::OnboardingToolsSection,
        Self::OnboardingAgentSection,
        Self::OnboardingInstallHelp,
        Self::OnboardingRetry,
        Self::OnboardingVersionControl,
        Self::OnboardingInstalled,
        Self::OnboardingNotInstalled,
        Self::OnboardingInstallGuide,
        Self::OnboardingThemeHint,
        Self::OnboardingOpeningProject,
        Self::OnboardingOpenFolder,
        Self::OnboardingOpenFolderDescription,
        Self::OnboardingWorktreeHint,
        Self::OnboardingBack,
        Self::OnboardingSkip,
        Self::OnboardingSaving,
        Self::OnboardingContinue,
        Self::OnboardingFinishHint,
        Self::OnboardingDeveloperTitle,
        Self::OnboardingDeveloperCompleted,
        Self::OnboardingDeveloperIncomplete,
        Self::OnboardingRunAgain,
        Self::OnboardingResetAndRun,
        Self::MediaViewerReset,
        Self::ApprovalQuestion,
        Self::ApprovalTimedOut,
        Self::ApprovalSkipped,
        Self::ApprovalError,
        Self::ApprovalAnswered,
        Self::ApprovalWaiting,
        Self::ApprovalInterrupted,
        Self::ApprovalAsking,
        Self::ApprovalSubmit,
        Self::ApprovalRequired,
        Self::TerminalTitle,
        Self::TerminalFindPlaceholder,
        Self::TerminalStop,
        Self::TerminalRestart,
        Self::TerminalStarting,
        Self::TerminalReady,
        Self::TerminalExited,
        Self::TerminalError,
        Self::TerminalNoResults,
        Self::ConversationSelectAll,
        Self::WorktreeFilterAllProjects,
        Self::WorktreeFilterFinishedOnly,
        Self::WorktreeFilterEmpty,
        Self::WorktreeActivityFinished,
        Self::WorktreeActivityActive,
        Self::WorktreeActivityUnknown,
    ];
}

const fn english(key: MessageKey) -> &'static str {
    match key {
        MessageKey::SettingsGeneral => "General",
        MessageKey::SettingsAppearance => "Appearance",
        MessageKey::SettingsWorkspace => "Workspace",
        MessageKey::SettingsEditor => "Editor",
        MessageKey::SettingsNotifications => "Notifications",
        MessageKey::SettingsMcp => "MCP",
        MessageKey::SettingsAgents => "Agents",
        MessageKey::SettingsDeveloper => "Developer",
        MessageKey::LanguageTitle => "Display Language",
        MessageKey::LanguageDescription => "Switch the display language of the application.",
        MessageKey::HiddenFilesTitle => "Hidden directories",
        MessageKey::HiddenFilesDescription => "Show dot-prefixed folders in the Files file tree.",
        MessageKey::AnalyticsTitle => "Usage Analytics",
        MessageKey::AnalyticsDescription => {
            "Send anonymous usage data to help improve Chro. No personal content is collected."
        }
        MessageKey::AppVersion => "App Version",
        MessageKey::NotificationsDescription => "Desktop notifications for background activity.",
        MessageKey::NotificationsEnabledTitle => "Enable Notifications",
        MessageKey::NotificationsEnabledDescription => "Allow chro to show desktop notifications.",
        MessageKey::NotificationsTaskCompleteTitle => "Agent Task Complete",
        MessageKey::NotificationsTaskCompleteDescription => {
            "Notify when an agent finishes while the app is in the background."
        }
        MessageKey::NotificationsInputNeededTitle => "Agent Waiting for Answer",
        MessageKey::NotificationsInputNeededDescription => {
            "Notify when an agent asks a question and starts waiting for your answer while the app is in the background."
        }
        MessageKey::AppearanceSystem => "System",
        MessageKey::AppearanceLight => "Light",
        MessageKey::AppearanceDark => "Dark",
        MessageKey::AppearanceThemeDescription => {
            "Color theme for the whole application. System follows your OS setting."
        }
        MessageKey::EditorFontSize => "Font Size",
        MessageKey::EditorFontSizeDescription => "Font size in pixels for the editor content.",
        MessageKey::EditorLineHeight => "Line Height",
        MessageKey::EditorLineHeightDescription => "Line height multiplier for the editor content.",
        MessageKey::SavePreferencesError => "Could not save preferences: {error}",
        MessageKey::SaveNotificationsError => "Could not save notification settings: {error}",
        MessageKey::SaveEditorError => "Could not save editor settings: {error}",
        MessageKey::RelativeJustNow => "just now",
        MessageKey::FileTreeItems => "{count} items",
        MessageKey::FileTreeRename => "Rename",
        MessageKey::SourceControlUpToDate => "Up to date with {baseRef}",
        MessageKey::FileTreeCrossRootMove => {
            "Move and import files within the primary project folder."
        }
        MessageKey::OnboardingAgentTitle => "Pick your coding agent",
        MessageKey::OnboardingAgentSubtitle => {
            "Chro detects the CLI agents already on your machine. Choose a default. You can install any that are missing and switch any time."
        }
        MessageKey::OnboardingCapabilitiesTitle => "Set up your agents",
        MessageKey::OnboardingCapabilitiesSubtitle => {
            "Choose what to set up so agents can hand work to each other through Chro, and so you can drive Chro from your own terminal."
        }
        MessageKey::OnboardingSkillTitle => "Teach agents to use chro",
        MessageKey::OnboardingSkillDescription => {
            "Adds a short skill to Claude Code and Codex. It tells them when to hand work to another session, wait for it, or answer its approvals, and to load the commands with `chro skill show`. Agents outside Chro can see it too."
        }
        MessageKey::OnboardingCommandTitle => "Use chro from your terminal",
        MessageKey::OnboardingCommandDescription => {
            "Registers the `chro` command in your shell. It links to this app and updates with it. Agents started by Chro have it already."
        }
        MessageKey::OnboardingCapabilitiesHint => {
            "Only what is switched on is set up when you continue. You can change either later from Agent status in the title bar."
        }
        MessageKey::OnboardingSetUpAndContinue => "Set up and continue",
        MessageKey::OnboardingThemeTitle => "Make it feel like home",
        MessageKey::OnboardingThemeSubtitle => {
            "Pick the look you'll stare at for hours. Changes preview instantly."
        }
        MessageKey::OnboardingWorkspaceTitle => "Open your first project",
        MessageKey::OnboardingWorkspaceSubtitle => {
            "Point Chro at a local repo. This is where your agents will work."
        }
        MessageKey::OnboardingWelcomeTitle => "Welcome to Chro",
        MessageKey::OnboardingWelcomeDescription => {
            "Run your coding agents as real teammates: assign a task, watch it work in an isolated worktree, review the diff. {count} quick steps."
        }
        MessageKey::OnboardingGetStarted => "Get started",
        MessageKey::OnboardingAlreadyConfigured => "I've done this before →",
        MessageKey::OnboardingClose => "Close setup",
        MessageKey::OnboardingToolsSection => "TOOLS",
        MessageKey::OnboardingAgentSection => "AGENT",
        MessageKey::OnboardingInstallHelp => {
            "Not installed? Follow the agent's own install guide, then come back: Chro picks it up automatically. You'll sign in the first time you run the agent's CLI."
        }
        MessageKey::OnboardingRetry => "Retry",
        MessageKey::OnboardingVersionControl => "Version control system",
        MessageKey::OnboardingInstalled => "Installed",
        MessageKey::OnboardingNotInstalled => "Not installed",
        MessageKey::OnboardingInstallGuide => "Install guide",
        MessageKey::OnboardingThemeHint => {
            "You can fine-tune every color later in Settings → Appearance."
        }
        MessageKey::OnboardingOpeningProject => "Opening project…",
        MessageKey::OnboardingOpenFolder => "Open a folder",
        MessageKey::OnboardingOpenFolderDescription => {
            "Choose an existing folder on this machine. Git repos are detected"
        }
        MessageKey::OnboardingWorktreeHint => {
            "Chro creates an isolated worktree per task, so your main branch stays untouched."
        }
        MessageKey::OnboardingBack => "Back",
        MessageKey::OnboardingSkip => "Skip",
        MessageKey::OnboardingSaving => "Saving…",
        MessageKey::OnboardingContinue => "Continue",
        MessageKey::OnboardingFinishHint => "Open a project to finish",
        MessageKey::OnboardingDeveloperTitle => "Onboarding",
        MessageKey::OnboardingDeveloperCompleted => {
            "Completed. Reopen the flow without changing saved choices."
        }
        MessageKey::OnboardingDeveloperIncomplete => {
            "Not completed. It will open after UI state hydration."
        }
        MessageKey::OnboardingRunAgain => "Run again",
        MessageKey::OnboardingResetAndRun => "Reset & run",
        MessageKey::MediaViewerReset => "Reset",
        MessageKey::ApprovalQuestion => "Question",
        MessageKey::ApprovalTimedOut => "Timed out",
        MessageKey::ApprovalSkipped => "Skipped",
        MessageKey::ApprovalError => "Error",
        MessageKey::ApprovalAnswered => "Question answered",
        MessageKey::ApprovalWaiting => "Waiting for response...",
        MessageKey::ApprovalInterrupted => "Interrupted",
        MessageKey::ApprovalAsking => "Asking question...",
        MessageKey::ApprovalSubmit => "Submit",
        MessageKey::ApprovalRequired => "Approval required",
        MessageKey::TerminalTitle => "Terminal",
        MessageKey::TerminalFindPlaceholder => "Find in terminal",
        MessageKey::TerminalStop => "Stop",
        MessageKey::TerminalRestart => "Restart",
        MessageKey::TerminalStarting => "starting",
        MessageKey::TerminalReady => "ready",
        MessageKey::TerminalExited => "exited",
        MessageKey::TerminalError => "error",
        MessageKey::TerminalNoResults => "No results",
        MessageKey::ConversationSelectAll => "Select all",
        MessageKey::WorktreeFilterAllProjects => "All projects",
        MessageKey::WorktreeFilterFinishedOnly => "Finished only",
        MessageKey::WorktreeFilterEmpty => "No worktree directories match the filter.",
        MessageKey::WorktreeActivityFinished => "Finished",
        MessageKey::WorktreeActivityActive => "Active",
        MessageKey::WorktreeActivityUnknown => "No task",
    }
}

const fn japanese(key: MessageKey) -> &'static str {
    match key {
        MessageKey::SettingsGeneral => "一般",
        MessageKey::SettingsAppearance => "外観",
        MessageKey::SettingsWorkspace => "ワークスペース",
        MessageKey::SettingsEditor => "エディタ",
        MessageKey::SettingsNotifications => "通知",
        MessageKey::SettingsMcp => "MCP",
        MessageKey::SettingsAgents => "エージェント",
        MessageKey::SettingsDeveloper => "開発用",
        MessageKey::LanguageTitle => "表示言語",
        MessageKey::LanguageDescription => "アプリの表示言語を切り替えます。",
        MessageKey::HiddenFilesTitle => "隠しフォルダ",
        MessageKey::HiddenFilesDescription => "ファイルツリーに、名前がピリオド（.）で始まるフォルダを表示します。",
        MessageKey::AnalyticsTitle => "利用状況の分析",
        MessageKey::AnalyticsDescription => {
            "Chro の改善に役立てるため、利用状況を匿名で送信します。個人のコンテンツは収集しません。"
        }
        MessageKey::AppVersion => "アプリのバージョン",
        MessageKey::NotificationsDescription => "バックグラウンドでの作業状況をデスクトップに通知します。",
        MessageKey::NotificationsEnabledTitle => "通知を有効にする",
        MessageKey::NotificationsEnabledDescription => {
            "Chro のデスクトップ通知を許可します。"
        }
        MessageKey::NotificationsTaskCompleteTitle => "エージェントのタスク完了",
        MessageKey::NotificationsTaskCompleteDescription => {
            "Chro がバックグラウンドにあるとき、エージェントがタスクを終えると通知します。"
        }
        MessageKey::NotificationsInputNeededTitle => "エージェントからの質問",
        MessageKey::NotificationsInputNeededDescription => {
            "Chro がバックグラウンドにあるとき、エージェントが回答を求めて質問すると通知します。"
        }
        MessageKey::AppearanceSystem => "システム",
        MessageKey::AppearanceLight => "ライト",
        MessageKey::AppearanceDark => "ダーク",
        MessageKey::AppearanceThemeDescription => {
            "アプリ全体の配色を選びます。「システム」を選ぶと OS の設定に合わせて切り替わります。"
        }
        MessageKey::EditorFontSize => "フォントサイズ",
        MessageKey::EditorFontSizeDescription => "エディタの文字サイズをピクセル単位で指定します。",
        MessageKey::EditorLineHeight => "行の高さ",
        MessageKey::EditorLineHeightDescription => "エディタの行の高さを倍率で指定します。",
        MessageKey::SavePreferencesError => "設定を保存できませんでした: {error}",
        MessageKey::SaveNotificationsError => "通知設定を保存できませんでした: {error}",
        MessageKey::SaveEditorError => "エディタ設定を保存できませんでした: {error}",
        MessageKey::RelativeJustNow => "たった今",
        MessageKey::FileTreeItems => "{count}件",
        MessageKey::FileTreeRename => "名前を変更",
        MessageKey::SourceControlUpToDate => "{baseRef} と同期済み",
        MessageKey::FileTreeCrossRootMove => {
            "ファイルの移動やインポートは、プロジェクトのメインフォルダ内で行ってください。"
        }
        MessageKey::OnboardingAgentTitle => "コーディングエージェントを選択",
        MessageKey::OnboardingAgentSubtitle => {
            "この端末で検出した CLI エージェントから、既定のエージェントを選んでください。後から別のエージェントをインストールして、いつでも切り替えられます。"
        }
        MessageKey::OnboardingCapabilitiesTitle => "エージェントの設定",
        MessageKey::OnboardingCapabilitiesSubtitle => {
            "Chro を通じてエージェント同士で作業を引き継ぐ機能や、ターミナルから Chro を操作する機能を選んでください。"
        }
        MessageKey::OnboardingSkillTitle => "エージェントに Chro の使い方を教える",
        MessageKey::OnboardingSkillDescription => {
            "Claude Code と Codex に短いスキルを追加します。内容は、別のセッションに作業を任せる場面、完了を待つ場面、承認依頼に答える場面と、chro skill show でコマンドを読み込む手順です。Chro の外で動くエージェントも参照できます。"
        }
        MessageKey::OnboardingCommandTitle => "ターミナルで chro コマンドを使う",
        MessageKey::OnboardingCommandDescription => {
            "シェルに chro コマンドを登録します。アプリへのリンクなので、更新はアプリと同時です。Chro から起動したエージェントは登録前でもこのコマンドを使えます。"
        }
        MessageKey::OnboardingCapabilitiesHint => {
            "続けると、オンにした項目だけを設定します。どちらも後からタイトルバーの「エージェントの状態」で変更できます。"
        }
        MessageKey::OnboardingSetUpAndContinue => "設定して続ける",
        MessageKey::OnboardingThemeTitle => "外観を選ぶ",
        MessageKey::OnboardingThemeSubtitle => {
            "見やすいテーマを選んでください。変更はすぐにプレビューに反映されます。"
        }
        MessageKey::OnboardingWorkspaceTitle => "最初のプロジェクトを開く",
        MessageKey::OnboardingWorkspaceSubtitle => {
            "エージェントが作業するローカルリポジトリを選んでください。"
        }
        MessageKey::OnboardingWelcomeTitle => "Chro へようこそ",
        MessageKey::OnboardingWelcomeDescription => {
            "コーディングエージェントにタスクを任せ、専用の Worktree で作業の進み具合や差分を確認できます。初期設定は{count}ステップです。"
        }
        MessageKey::OnboardingGetStarted => "はじめる",
        MessageKey::OnboardingAlreadyConfigured => "設定済みの方はこちら →",
        MessageKey::OnboardingClose => "セットアップを閉じる",
        MessageKey::OnboardingToolsSection => "ツール",
        MessageKey::OnboardingAgentSection => "エージェント",
        MessageKey::OnboardingInstallHelp => {
            "各エージェントのガイドに従ってインストールし、この画面に戻ってください。Chro が自動で検出します。初めてエージェントの CLI を起動するときにサインインしてください。"
        }
        MessageKey::OnboardingRetry => "再試行",
        MessageKey::OnboardingVersionControl => "バージョン管理システム",
        MessageKey::OnboardingInstalled => "インストール済み",
        MessageKey::OnboardingNotInstalled => "未インストール",
        MessageKey::OnboardingInstallGuide => "インストールガイド",
        MessageKey::OnboardingThemeHint => "色は後から「設定 → 外観」で細かく調整できます。",
        MessageKey::OnboardingOpeningProject => "プロジェクトを開いています…",
        MessageKey::OnboardingOpenFolder => "フォルダを開く",
        MessageKey::OnboardingOpenFolderDescription => {
            "この端末にあるフォルダを選んでください。Git リポジトリは自動で検出されます。"
        }
        MessageKey::OnboardingWorktreeHint => {
            "Chro はタスクごとに専用の Worktree を作成するため、メインブランチには影響しません。"
        }
        MessageKey::OnboardingBack => "戻る",
        MessageKey::OnboardingSkip => "スキップ",
        MessageKey::OnboardingSaving => "保存中…",
        MessageKey::OnboardingContinue => "続ける",
        MessageKey::OnboardingFinishHint => "プロジェクトを開くと完了します",
        MessageKey::OnboardingDeveloperTitle => "初期設定",
        MessageKey::OnboardingDeveloperCompleted => {
            "初期設定は完了しています。保存した設定を変えずにもう一度開けます。"
        }
        MessageKey::OnboardingDeveloperIncomplete => "初期設定は未完了です。画面の状態を読み込んでから初期設定を開きます。",
        MessageKey::OnboardingRunAgain => "もう一度実行",
        MessageKey::OnboardingResetAndRun => "リセットして実行",
        MessageKey::MediaViewerReset => "リセット",
        MessageKey::ApprovalQuestion => "質問",
        MessageKey::ApprovalTimedOut => "タイムアウト",
        MessageKey::ApprovalSkipped => "スキップ済み",
        MessageKey::ApprovalError => "エラー",
        MessageKey::ApprovalAnswered => "回答済み",
        MessageKey::ApprovalWaiting => "回答を待っています…",
        MessageKey::ApprovalInterrupted => "中断されました",
        MessageKey::ApprovalAsking => "質問しています…",
        MessageKey::ApprovalSubmit => "送信",
        MessageKey::ApprovalRequired => "承認が必要です",
        MessageKey::TerminalTitle => "ターミナル",
        MessageKey::TerminalFindPlaceholder => "ターミナル内を検索",
        MessageKey::TerminalStop => "停止",
        MessageKey::TerminalRestart => "再起動",
        MessageKey::TerminalStarting => "起動中",
        MessageKey::TerminalReady => "実行中",
        MessageKey::TerminalExited => "終了",
        MessageKey::TerminalError => "エラー",
        MessageKey::TerminalNoResults => "結果なし",
        MessageKey::ConversationSelectAll => "すべて選択",
        MessageKey::WorktreeFilterAllProjects => "すべてのプロジェクト",
        MessageKey::WorktreeFilterFinishedOnly => "完了済みのみ",
        MessageKey::WorktreeFilterEmpty => "条件に一致する Worktree はありません。",
        MessageKey::WorktreeActivityFinished => "完了済み",
        MessageKey::WorktreeActivityActive => "作業中",
        MessageKey::WorktreeActivityUnknown => "タスクなし",
    }
}

fn replace(template: &str, replacements: &[(&str, &str)]) -> String {
    replacements
        .iter()
        .fold(template.to_owned(), |output, (key, value)| {
            output.replace(&format!("{{{key}}}"), value)
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelativeTimeStyle {
    Compact,
    Long,
}

pub fn format_relative_time(
    locale: Locale,
    now_millis: i64,
    timestamp_millis: i64,
    style: RelativeTimeStyle,
) -> String {
    let minutes = now_millis.saturating_sub(timestamp_millis).max(0) / 60_000;
    if style == RelativeTimeStyle::Compact {
        let (value, en, ja) = match minutes {
            0 => {
                return match locale {
                    Locale::En => "now".into(),
                    Locale::Ja => "今".into(),
                };
            }
            1..60 => (minutes, "m", "分前"),
            60..1440 => (minutes / 60, "h", "時間前"),
            _ => match minutes / 1440 {
                days @ 1..7 => (days, "d", "日前"),
                days @ 7..30 => (days / 7, "w", "週間前"),
                days @ 30..365 => (days / 30, "mo", "か月前"),
                days => (days / 365, "y", "年前"),
            },
        };
        let unit = match locale {
            Locale::En => en,
            Locale::Ja => ja,
        };
        return format!("{value}{unit}");
    }

    if minutes < 1 {
        return locale.text(MessageKey::RelativeJustNow).into();
    }
    if minutes < 60 {
        return match locale {
            Locale::En if minutes == 1 => "1 minute ago".into(),
            Locale::En => format!("{minutes} minutes ago"),
            Locale::Ja => format!("{minutes}分前"),
        };
    }
    let hours = minutes / 60;
    if hours < 24 {
        return match locale {
            Locale::En if hours == 1 => "1 hour ago".into(),
            Locale::En => format!("{hours} hours ago"),
            Locale::Ja => format!("{hours}時間前"),
        };
    }
    let days = hours / 24;
    match locale {
        Locale::En if days == 1 => "1 day ago".into(),
        Locale::En => format!("{days} days ago"),
        Locale::Ja => format!("{days}日前"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DateParts {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
}

pub fn format_date(locale: Locale, date: DateParts) -> String {
    match locale {
        Locale::En => format!(
            "{} {}, {}, {:02}:{:02}",
            english_month(date.month),
            date.day,
            date.year,
            date.hour,
            date.minute
        ),
        Locale::Ja => format!(
            "{}年{}月{}日 {:02}:{:02}",
            date.year, date.month, date.day, date.hour, date.minute
        ),
    }
}

pub fn format_date_label(locale: Locale, date: DateParts, current_year: i32) -> String {
    match (locale, date.year == current_year) {
        (Locale::En, true) => format!("{} {}", english_month(date.month), date.day),
        (Locale::En, false) => {
            format!("{} {}, {}", english_month(date.month), date.day, date.year)
        }
        (Locale::Ja, true) => format!("{}月{}日", date.month, date.day),
        (Locale::Ja, false) => format!("{}年{}月{}日", date.year, date.month, date.day),
    }
}

const fn english_month(month: u8) -> &'static str {
    match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "?",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_typed_key_has_both_nonempty_translations() {
        for key in MessageKey::ALL {
            assert!(!Locale::En.text(*key).is_empty(), "missing English {key:?}");
            assert!(
                !Locale::Ja.text(*key).is_empty(),
                "missing Japanese {key:?}"
            );
        }
        assert!(TranslationKey::ALL.len() >= 778);
        let source_keys = TranslationKey::ALL
            .iter()
            .map(|key| key.source_key())
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(source_keys.len(), TranslationKey::ALL.len());
        let catalog: std::collections::BTreeMap<String, String> =
            serde_json::from_str(include_str!("i18n/en.json")).unwrap();
        assert_eq!(TranslationKey::ALL.len(), catalog.len());
        for key in TranslationKey::ALL {
            assert!(
                !Locale::En.original_text(key).is_empty(),
                "missing English {key:?}"
            );
            assert!(
                !Locale::Ja.original_text(key).is_empty(),
                "missing Japanese {key:?}"
            );
            assert!(!key.source_key().is_empty());
        }
    }

    #[test]
    fn smoke_home_copy_is_available_in_both_catalogs() {
        for (key, english, japanese) in [
            ("homeTitle", "Home", "ホーム"),
            ("homeOpen", "OPEN", "開く"),
            ("homeRecent", "RECENT", "最近のセッション"),
            ("homeSearchFiles", "Search files…", "ファイルを検索…"),
            ("homeSkills", "Skills", "スキル"),
            (
                "homeUntitledSession",
                "Untitled session",
                "無題のセッション",
            ),
            (
                "homeNoOpenProjects",
                "No open projects",
                "開いているプロジェクトはありません",
            ),
            ("homeNoMatches", "No matches", "一致する項目はありません"),
        ] {
            let typed = TranslationKey::ALL
                .into_iter()
                .find(|typed| typed.source_key() == key)
                .expect(key);
            assert_eq!(Locale::En.original_text(typed), english, "English {key}");
            assert_eq!(Locale::Ja.original_text(typed), japanese, "Japanese {key}");
        }
    }

    #[test]
    fn locale_tags_fallback_to_english() {
        assert_eq!(Locale::from_language_tag("ja-JP"), Locale::Ja);
        assert_eq!(Locale::from_language_tag("JA_jp"), Locale::Ja);
        assert_eq!(Locale::from_language_tag("en-US"), Locale::En);
        assert_eq!(Locale::from_language_tag("fr"), Locale::En);
    }

    #[test]
    fn replacements_and_plural_forms_are_locale_aware() {
        assert_eq!(
            Locale::Ja.format(MessageKey::SaveEditorError, &[("error", "失敗")]),
            "エディタ設定を保存できませんでした: 失敗"
        );
        assert_eq!(
            Locale::En.format_count(CountMessageKey::SelectedItems, 1),
            "1 item selected"
        );
        assert_eq!(
            Locale::En.format_count(CountMessageKey::SelectedItems, 2),
            "2 items selected"
        );
        assert_eq!(
            Locale::Ja.format_count(CountMessageKey::SelectedItems, 2),
            "2件選択中"
        );
        assert_eq!(
            Locale::En.format_count(CountMessageKey::ConflictedFiles, 1),
            "1 file"
        );
        assert_eq!(
            Locale::En.format_count(CountMessageKey::ConflictedFiles, 3),
            "3 files"
        );
        assert_eq!(
            Locale::Ja.format_count(CountMessageKey::ConflictedFiles, 3),
            "3件のファイル"
        );
    }

    #[test]
    fn relative_time_preserves_original_compact_thresholds() {
        let minute = 60_000;
        for (minutes, en, ja) in [
            (0, "now", "今"),
            (1, "1m", "1分前"),
            (60, "1h", "1時間前"),
            (1440, "1d", "1日前"),
            (7 * 1440, "1w", "1週間前"),
            (30 * 1440, "1mo", "1か月前"),
            (365 * 1440, "1y", "1年前"),
        ] {
            let now = minutes * minute;
            let style = RelativeTimeStyle::Compact;
            assert_eq!(format_relative_time(Locale::En, now, 0, style), en);
            assert_eq!(format_relative_time(Locale::Ja, now, 0, style), ja);
        }
        assert_eq!(
            format_relative_time(
                Locale::En,
                10 * minute,
                5 * minute,
                RelativeTimeStyle::Compact
            ),
            "5m"
        );
        assert_eq!(
            format_relative_time(Locale::Ja, 120 * minute, 0, RelativeTimeStyle::Long),
            "2時間前"
        );
        assert_eq!(
            format_relative_time(Locale::En, 1_440 * minute, 0, RelativeTimeStyle::Long),
            "1 day ago"
        );
    }

    #[test]
    fn date_labels_follow_english_and_japanese_ordering() {
        let date = DateParts {
            year: 2026,
            month: 7,
            day: 22,
            hour: 9,
            minute: 5,
        };
        assert_eq!(format_date(Locale::En, date), "Jul 22, 2026, 09:05");
        assert_eq!(format_date(Locale::Ja, date), "2026年7月22日 09:05");
        assert_eq!(format_date_label(Locale::En, date, 2026), "Jul 22");
        assert_eq!(format_date_label(Locale::Ja, date, 2025), "2026年7月22日");
    }
}

#[cfg(test)]
mod settings_parity_tests {
    use super::*;

    #[test]
    fn truncated_file_banner_is_localized() {
        let en = Locale::En.original_text(TranslationKey::FileTruncatedPreview);
        let ja = Locale::Ja.original_text(TranslationKey::FileTruncatedPreview);
        assert_eq!(
            en,
            "This file is too large to load completely. Showing a truncated preview."
        );
        assert!(ja.contains("先頭"), "{ja}");
    }

    #[test]
    fn panel_fallback_says_chro_cannot_show_the_file() {
        let en = replace(
            Locale::En.original_text(TranslationKey::EdgePanelFallbackOpened),
            &[("reason", "read failed")],
        );
        assert!(en.starts_with("chro can't show this file"), "{en}");
        let ja = replace(
            Locale::Ja.original_text(TranslationKey::EdgePanelFallbackOpened),
            &[("reason", "read failed")],
        );
        assert!(ja.starts_with("chro では表示できない"), "{ja}");
        assert!(en.contains("read failed") && ja.contains("read failed"));
    }

    #[test]
    fn edge_panel_messages_render_in_both_locales_without_unbound_placeholders() {
        for locale in [Locale::En, Locale::Ja] {
            let tooltip = replace(
                locale.original_text(TranslationKey::EdgeSessionChangesTooltip),
                &[
                    ("branch", "feature/example · main"),
                    ("added", "1,234"),
                    ("deleted", "2"),
                    ("count", "4"),
                ],
            );
            for value in ["feature/example · main", "+1,234", "-2", "4"] {
                assert!(tooltip.contains(value), "{locale:?}: {tooltip}");
            }
            assert!(!tooltip.contains(['{', '}']), "{tooltip}");
            let branch = replace(
                locale.original_text(TranslationKey::EdgePanelBranchDescription),
                &[("branch", "ch/task"), ("target", "main")],
            );
            assert!(branch.contains("ch/task → main"), "{branch}");
            assert!(!branch.contains(['{', '}']), "{branch}");
            for key in [
                TranslationKey::EdgePanelFallbackOpened,
                TranslationKey::EdgePanelFallbackFailed,
            ] {
                let message = replace(
                    locale.original_text(key),
                    &[("reason", "read failed"), ("error", "app failed")],
                );
                assert!(message.contains("read failed"));
                assert!(!message.contains(['{', '}']), "{message}");
            }
        }
    }

    #[test]
    fn work_locations_use_the_same_names_in_settings_and_the_picker() {
        use TranslationKey as T;
        for (key, en, ja) in [
            (
                T::SettingsTabsCloudLocations,
                "Cloud & locations",
                "Cloud・接続先",
            ),
            (T::CloudLocationComputer, "This Mac", "この Mac"),
            (T::CloudLocationCloud, "Cloud", "Cloud"),
            (
                T::CloudManageLocations,
                "Manage locations…",
                "接続先を管理…",
            ),
            (T::RemoteHostConnect, "Connect", "接続"),
            (T::RemoteHostConnecting, "Connecting…", "接続中…"),
        ] {
            assert_eq!(Locale::En.original_text(key), en);
            assert_eq!(Locale::Ja.original_text(key), ja);
        }
    }

    #[test]
    fn settings_catalog_has_beta_move_color_and_diff_copy() {
        for key in [
            "betaFeaturesTitle",
            "betaFeaturesDescription",
            "betaTaskReferencesTitle",
            "betaTaskReferencesDescription",
            "moveItemsMenu",
            "moveSingleItemMenu",
            "moveItemsDialogTitle",
            "moveItemsDialogDescription",
            "moveItemsSearchPlaceholder",
            "moveItemsProjectRoot",
            "moveItemsNoFolders",
            "moveItemsAction",
            "moveItemsGenericError",
            "projectColor",
            "projectColorSaturation",
            "projectColorClear",
            "conversationHistoryLoadFailed",
            "conversationHistoryRetry",
            "diffViewerLoading",
        ] {
            assert!(
                TranslationKey::ALL
                    .iter()
                    .any(|value| value.source_key() == key),
                "missing {key}"
            );
        }
    }

    #[test]
    fn view_menu_zoom_labels_follow_the_platform_wording() {
        for (key, en, ja) in [
            (TranslationKey::ViewZoomIn, "Zoom In", "拡大"),
            (TranslationKey::ViewZoomOut, "Zoom Out", "縮小"),
            (
                TranslationKey::ViewActualSize,
                "Actual Size",
                "実際のサイズ",
            ),
        ] {
            assert_eq!(Locale::En.original_text(key), en);
            assert_eq!(Locale::Ja.original_text(key), ja);
        }
    }
}
