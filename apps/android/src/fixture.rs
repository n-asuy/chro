//! A synthetic workspace for the offline build: the shapes a real desktop
//! sends (delegations, continuations, references, questions and unread
//! results), with invented titles. Times are relative to launch.
use crate::store::{Entry, Store, Waiting};
use chrono::{DateTime, Duration, Local, Timelike, Utc};
use ios::screens::session::question_flow::QuestionFlow;
use ios::services::composer::AgentKind;
use ios::services::conversation::{Question, QuestionOption};
use ios::services::projects::ProjectSummary;
use ios::services::sessions::{short_id, SessionSummary};

pub const MOCKUP: &str = "mockup";
pub const BETA_PMO: &str = "beta-pmo";
pub const BUSINESS: &str = "business-pmo";
pub const STRATEGY: &str = "strategy";
pub const HANDOFF: &str = "handoff";
pub const STG_WEB: &str = "stg-web";
pub const ACCESS: &str = "access-check";

const CLAUDE: &str = "CLAUDE_CODE";
const CODEX: &str = "CODEX";
const ANTIGRAVITY: &str = "ANTIGRAVITY";

struct Spec<'a> {
    id: &'a str,
    project: &'a str,
    title: &'a str,
    agent: &'a str,
    state: State,
    /// Minutes before launch the session last changed.
    updated: i64,
    delegated_from: Option<&'a str>,
    forked_from: Option<&'a str>,
    summary: Option<&'a str>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Running,
    Waiting,
    Read,
    Unread,
}

impl<'a> Spec<'a> {
    fn new(id: &'a str, project: &'a str, title: &'a str, agent: &'a str) -> Self {
        Self {
            id,
            project,
            title,
            agent,
            state: State::Read,
            updated: 0,
            delegated_from: None,
            forked_from: None,
            summary: None,
        }
    }
    fn state(mut self, state: State, updated: i64) -> Self {
        self.state = state;
        self.updated = updated;
        self
    }
    fn delegated_from(mut self, parent: &'a str) -> Self {
        self.delegated_from = Some(parent);
        self
    }
    fn forked_from(mut self, title: &'a str) -> Self {
        self.forked_from = Some(title);
        self
    }
    fn summary(mut self, summary: &'a str) -> Self {
        self.summary = Some(summary);
        self
    }

    /// `today` scales the offsets within the last day, so that what
    /// changed today still did after midnight.
    fn session(&self, now: DateTime<Utc>, today: f64) -> SessionSummary {
        let minutes = if self.updated < 60 * 24 {
            (self.updated as f64 * today).round() as i64
        } else {
            self.updated
        };
        let updated_at = now - Duration::minutes(minutes);
        SessionSummary {
            id: self.id.to_owned(),
            short_id: short_id(self.id),
            project_id: self.project.to_owned(),
            title: Some(self.title.to_owned()),
            status: match self.state {
                State::Running | State::Waiting => "in_progress",
                State::Read | State::Unread => "completed",
            }
            .to_owned(),
            is_running: self.state == State::Running,
            awaiting_input: self.state == State::Waiting,
            worktree_deleted: false,
            delegated_from_id: self.delegated_from.map(str::to_owned),
            forked_from_title: self.forked_from.map(str::to_owned),
            note: None,
            summary: self.summary.map(str::to_owned),
            agent: AgentKind(self.agent.to_owned()),
            last_executor: Some(self.agent.to_owned()),
            model: None,
            branch: None,
            target_branch: None,
            icon: None,
            merge_state: None,
            created_at: updated_at - Duration::minutes(37),
            updated_at,
        }
    }
}

fn project(id: &str, name: &str) -> ProjectSummary {
    ProjectSummary {
        id: id.to_owned(),
        name: name.to_owned(),
        path: format!("/workspace/{name}"),
        is_git_repository: true,
        badge_color: None,
    }
}

fn question(header: &str, text: &str, options: &[(&str, &str)]) -> Question {
    Question {
        question: text.to_owned(),
        header: header.to_owned(),
        options: options
            .iter()
            .map(|(label, description)| QuestionOption {
                label: (*label).to_owned(),
                description: (*description).to_owned(),
            })
            .collect(),
        multi_select: false,
    }
}

/// How much of the day's offsets fit since local midnight.
fn today_scale(now: DateTime<Utc>, specs: &[Spec<'_>]) -> f64 {
    let since_midnight = f64::from(now.with_timezone(&Local).num_seconds_from_midnight()) / 60.;
    let latest = specs
        .iter()
        .map(|s| s.updated)
        .filter(|minutes| *minutes < 60 * 24)
        .max()
        .unwrap_or(0);
    if latest == 0 {
        return 1.;
    }
    ((since_midnight - 1.) / latest as f64).clamp(0., 1.)
}

const BUSINESS_DELEGATED: [&str; 17] = [
    "パートナー開拓・フォーム営業・マッチング逆投稿",
    "イベント営業・賀詞交歓会・展示会出展助成",
    "MA・CRM設計とメール配信",
    "採用ページの更新と求人票の整理",
    "請求書テンプレートの見直し",
    "問い合わせフォームの導線整理",
    "導入事例の取材依頼",
    "料金表の比較資料",
    "展示会ブースの配置案",
    "営業資料の英語版",
    "顧客アンケートの集計",
    "サポート窓口の受付時間変更",
    "契約書ひな形の更新",
    "広報カレンダーの作成",
    "代理店向け説明会の準備",
    "見積り手順の文書化",
    "ウェビナー告知文の作成",
];

/// The workspace the offline build opens with, as it stands at `now`.
pub fn store(now: DateTime<Utc>) -> Store {
    let business_ids: Vec<String> = (0..BUSINESS_DELEGATED.len())
        .map(|n| format!("business-{n}"))
        .collect();
    let reader_ids: Vec<String> = (0..17).map(|n| format!("reader-{n}")).collect();
    let reader_titles: Vec<String> = (1..=17).map(|n| format!("週次レビュー {n}")).collect();
    let mut specs = vec![
        Spec::new(MOCKUP, "chro", "スマホUI整理モック", CLAUDE)
            .state(State::Running, 0)
            .forked_from("PMO（公開ベータ・High）"),
        Spec::new(BETA_PMO, "chro", "PMO（公開ベータ・High）", CODEX).state(State::Read, 64),
        Spec::new(BUSINESS, "workspace", "ビジネスPMO", ANTIGRAVITY).state(State::Read, 141),
        Spec::new(STRATEGY, "workspace", "戦略を考える", CLAUDE)
            .state(State::Read, 287)
            .forked_from("ビジネスPMO"),
        Spec::new(HANDOFF, "portal", "PMO引き継ぎ依頼", CLAUDE).state(State::Waiting, 2),
        Spec::new(STG_WEB, "portal", "STG 管理 Web の未実行テストの続行", CODEX)
            .state(State::Waiting, 3)
            .delegated_from(HANDOFF),
        Spec::new("stg-iphone", "portal", "STG の iPhone 実機で未対応課題の検証", CODEX)
            .state(State::Running, 1)
            .delegated_from(HANDOFF),
        Spec::new("stg-android", "portal", "STG の Android 実機で未対応課題の確認", CODEX)
            .state(State::Running, 4)
            .delegated_from(HANDOFF),
        Spec::new("android-cause", "portal", "Android T-301・T-508 の v2.0.0 起因調査", CODEX)
            .state(State::Running, 5)
            .delegated_from(HANDOFF),
        Spec::new("dev-pmo", "docs", "開発PMO", CODEX)
            .state(State::Unread, 75)
            .summary("表UI：幅390pxでの重なりを190pxから0pxに改善。残りの1件は確認待ちのため出荷保留です。"),
        Spec::new("delegation-list", "docs", "委譲一覧（引継ぎ元・全体的に設計）", ANTIGRAVITY)
            .state(State::Unread, 39)
            .summary("委譲先の一覧を引継ぎ元ごとに整理しました。"),
        Spec::new("qa-tool", "qa", "QA ツール", CLAUDE)
            .state(State::Unread, 41)
            .summary("回帰テストの手順を3件追加しました。"),
        Spec::new(ACCESS, "workspace", "閲覧権限の確認", CLAUDE).state(State::Read, 60 * 24 * 9),
    ];
    for (n, (id, title)) in business_ids.iter().zip(BUSINESS_DELEGATED).enumerate() {
        specs.push(
            Spec::new(id, "workspace", title, CODEX)
                .state(State::Read, 150 + 9 * n as i64)
                .delegated_from(BUSINESS),
        );
    }
    for (n, (id, title)) in reader_ids.iter().zip(&reader_titles).enumerate() {
        specs.push(
            Spec::new(id, "workspace", title, CLAUDE).state(State::Read, 60 * 24 * (10 + n as i64)),
        );
    }

    let today = today_scale(now, &specs);
    let sessions: Vec<SessionSummary> = specs.iter().map(|s| s.session(now, today)).collect();
    let viewed = specs
        .iter()
        .filter(|s| s.state != State::Unread)
        .map(|s| (s.id.to_owned(), now))
        .collect();
    let mut uses = vec![(BUSINESS.to_owned(), ACCESS.to_owned())];
    uses.extend(
        reader_ids
            .iter()
            .map(|reader| (reader.clone(), BUSINESS.to_owned())),
    );

    let waiting = [
        (
            STG_WEB,
            57,
            vec![question(
                "続行",
                "空き容量が1.8 GiBで、前任の運用記録にある試験停止の基準5 GBを下回っています。今回はどう進めますか？ 既存ファイルの削除や共有環境の停止は行いません。",
                &[
                    ("今回のWeb試験は軽量な証跡で続行する", ""),
                    ("空きが5 GBを超えるまで実画面の操作を待つ", ""),
                ],
            )],
        ),
        (
            HANDOFF,
            58,
            vec![
                question(
                    "STG の範囲",
                    "STG で確認する範囲はどこまでですか？",
                    &[
                        ("管理 Web とアプリの両方 (Recommended)", "未対応課題のすべてを順に確認する。"),
                        ("管理 Web だけ", "アプリの確認は次回に回す。"),
                    ],
                ),
                question(
                    "ログイン",
                    "STG の管理 Web には、どのアカウントでログインしますか？",
                    &[
                        (
                            "ユーザーがログインして引き渡す (Recommended)",
                            "専用プロファイルのブラウザを開くので、ユーザーが自分でログインする。こちらは認証情報に触れない。",
                        ),
                        (
                            "パスワード管理の項目名を伝える",
                            "項目名を「その他」に書いてもらい、こちらが読み出してログインする。",
                        ),
                        (
                            "管理者に発行を依頼する",
                            "管理者アカウントが無い、または不明な場合。依頼文の案を用意する。",
                        ),
                    ],
                ),
                question(
                    "実施時期",
                    "いつ実施しますか？",
                    &[
                        ("今日中 (Recommended)", "空き容量が足りるうちに進める。"),
                        ("明日の午前", "共有環境が空いている時間に進める。"),
                    ],
                ),
            ],
        ),
    ]
    .into_iter()
    .map(|(id, minutes, questions)| {
        (
            id.to_owned(),
            Waiting {
                flow: QuestionFlow::new(questions),
                timeout_at: now + Duration::minutes(minutes) + Duration::seconds(30),
            },
        )
    })
    .collect();

    let delegated: Vec<String> = [STG_WEB, "stg-iphone", "stg-android", "android-cause"]
        .map(str::to_owned)
        .to_vec();
    let mut conversations: std::collections::HashMap<String, Vec<Entry>> = sessions
        .iter()
        .map(|s| {
            let mut entries = vec![Entry::Prompt(s.display_title().to_owned())];
            entries.extend(s.summary.clone().map(Entry::Reply));
            (s.id.clone(), entries)
        })
        .collect();
    conversations.insert(
        HANDOFF.to_owned(),
        vec![
            Entry::Prompt("引き継ぎ資料を読んで、STG の残りの検証を分担して進めてください。".into()),
            Entry::Reply(
                "引き継ぎ資料を確認しました。残りの検証は **4 件** です。並行して進めるため、それぞれ別のセッションに委譲します。".into(),
            ),
            Entry::Delegated(delegated),
        ],
    );

    Store {
        sessions,
        projects: vec![
            project("chro", "chro-orig"),
            project("workspace", "ai-workspace"),
            project("docs", "md-workspace"),
            project("qa", "qa-tool"),
            project("portal", "client-portal"),
        ],
        viewed,
        waiting,
        conversations,
        uses,
    }
}
