//! Framework-independent visual and interaction vocabulary shared by every
//! GPUI surface. Values are ported from the pinned desktop baseline rather
//! than inferred by individual views.

pub mod external_url;
pub mod host;
pub mod host_events;
pub mod i18n;
pub mod speech_text;

use serde::{Deserialize, Serialize};

/// User-selectable appearance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    Light,
    Dark,
    #[default]
    System,
}

/// An sRGB color with a normalized alpha channel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub red: f32,
    pub green: f32,
    pub blue: f32,
    pub alpha: f32,
}

impl Color {
    pub const fn rgb(red: u8, green: u8, blue: u8) -> Self {
        Self {
            red: red as f32 / 255.0,
            green: green as f32 / 255.0,
            blue: blue as f32 / 255.0,
            alpha: 1.0,
        }
    }

    pub const fn rgba(red: u8, green: u8, blue: u8, alpha: f32) -> Self {
        Self {
            red: red as f32 / 255.0,
            green: green as f32 / 255.0,
            blue: blue as f32 / 255.0,
            alpha,
        }
    }

    pub fn with_alpha(self, alpha: f32) -> Self {
        Self { alpha, ..self }
    }
}

/// Semantic colors used by the workspace shell and reusable controls.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SemanticColors {
    pub background: Color,
    pub background_secondary: Color,
    pub background_tertiary: Color,
    pub foreground: Color,
    pub foreground_secondary: Color,
    pub muted_foreground: Color,
    pub placeholder: Color,
    /// Section headings over list rows (sidebar bands). Quieter than
    /// `muted_foreground` so rows stay primary, but at least 3:1 on `muted`
    /// so the heading still reads; `placeholder` is too faint for that.
    pub caption: Color,
    pub card: Color,
    pub popover: Color,
    pub primary: Color,
    pub primary_foreground: Color,
    pub secondary: Color,
    pub muted: Color,
    pub accent: Color,
    pub border: Color,
    pub border_strong: Color,
    pub ring: Color,
    pub destructive: Color,
    pub destructive_foreground: Color,
    pub success: Color,
    pub warning: Color,
    pub hover_overlay: Color,
    pub pressed_overlay: Color,
    /// Color of drop shadows. Light tints it toward the cool neutral palette
    /// so a white surface stays clean where its shadow falls; dark is black.
    pub shadow: Color,
}

impl SemanticColors {
    /// Exact light palette from `apps/desktop/src/app/globals.css` and the
    /// shared shadcn token bridge at the pinned baseline.
    pub const LIGHT: Self = Self {
        background: Color::rgb(255, 255, 255),
        background_secondary: Color::rgb(246, 247, 249),
        background_tertiary: Color::rgb(238, 240, 243),
        foreground: Color::rgb(23, 24, 27),
        foreground_secondary: Color::rgb(61, 64, 70),
        muted_foreground: Color::rgb(98, 102, 110),
        placeholder: Color::rgb(155, 161, 170),
        caption: Color::rgb(132, 136, 143),
        card: Color::rgb(255, 255, 255),
        popover: Color::rgb(255, 255, 255),
        primary: Color::rgb(12, 108, 190),
        primary_foreground: Color::rgb(255, 255, 255),
        secondary: Color::rgb(241, 242, 245),
        muted: Color::rgb(241, 242, 245),
        accent: Color::rgb(238, 240, 243),
        border: Color::rgb(230, 232, 236),
        border_strong: Color::rgb(201, 205, 213),
        ring: Color::rgb(12, 108, 190),
        destructive: Color::rgb(220, 62, 66),
        destructive_foreground: Color::rgb(255, 255, 255),
        success: Color::rgb(62, 155, 79),
        warning: Color::rgb(255, 186, 24),
        hover_overlay: Color::rgba(20, 20, 22, 0.05),
        pressed_overlay: Color::rgba(20, 20, 22, 0.09),
        shadow: Color::rgb(30, 40, 70),
    };

    /// Exact dark semantic palette converted from the baseline's HSL tokens.
    pub const DARK: Self = Self {
        background: Color::rgb(28, 29, 33),
        background_secondary: Color::rgb(36, 37, 42),
        background_tertiary: Color::rgb(41, 42, 47),
        foreground: Color::rgb(222, 224, 230),
        foreground_secondary: Color::rgb(222, 224, 230),
        muted_foreground: Color::rgb(169, 172, 181),
        placeholder: Color::rgb(132, 136, 146),
        caption: Color::rgb(132, 136, 146),
        card: Color::rgb(32, 33, 38),
        popover: Color::rgb(32, 33, 38),
        primary: Color::rgb(75, 168, 235),
        primary_foreground: Color::rgb(11, 22, 25),
        secondary: Color::rgb(38, 39, 44),
        muted: Color::rgb(38, 39, 44),
        accent: Color::rgb(42, 44, 50),
        border: Color::rgb(43, 44, 50),
        border_strong: Color::rgb(65, 67, 75),
        ring: Color::rgb(75, 168, 235),
        destructive: Color::rgb(225, 84, 92),
        destructive_foreground: Color::rgb(255, 255, 255),
        success: Color::rgb(88, 180, 111),
        warning: Color::rgb(236, 177, 58),
        hover_overlay: Color::rgba(255, 255, 255, 0.06),
        pressed_overlay: Color::rgba(255, 255, 255, 0.10),
        shadow: Color::rgb(0, 0, 0),
    };

    pub const fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Dark => Self::DARK,
            ThemeMode::Light | ThemeMode::System => Self::LIGHT,
        }
    }
}

/// Typography values that affect baseline, wrapping, and perceived density.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypographyTokens {
    pub primary_family: &'static str,
    /// The bundled font that draws the symbols the primary family lacks
    /// (arrows, key symbols, ballot boxes); second in `fallback_families`,
    /// so every platform takes them from the same font.
    pub symbol_family: &'static str,
    /// The bundled monospace family for code and terminal text.
    pub mono_family: &'static str,
    /// The bundled family that draws Japanese (kana, kanji, full-width
    /// forms) on every platform; third in `fallback_families`, before any
    /// system CJK font.
    pub japanese_family: &'static str,
    pub fallback_families: &'static [&'static str],
    pub weight_regular: u16,
    pub weight_medium: u16,
    pub weight_semibold: u16,
    pub default_tracking_em: f32,
    pub workspace_tracking_em: f32,
    pub feature_settings: &'static [&'static str],
}

pub const TYPOGRAPHY: TypographyTokens = TypographyTokens {
    // `InterVariable` is the CSS alias used by chro-orig's @font-face rule.
    // GPUI resolves the embedded SFNT's real name table instead, where the
    // family is `Inter`; using the CSS alias silently falls back to the OS UI
    // font and changes every glyph metric, wrap point, and perceived size.
    primary_family: "Inter",
    symbol_family: "DejaVu Sans",
    mono_family: "Lilex",
    japanese_family: "Noto Sans JP",
    // The bundled families first, so every platform draws the same glyphs;
    // the system CJK families only draw Han characters Noto Sans JP lacks.
    fallback_families: &[
        "Inter",
        "DejaVu Sans",
        "Noto Sans JP",
        "Hiragino Sans",
        "Yu Gothic UI",
        "Yu Gothic",
        "Noto Sans CJK JP",
        "Meiryo",
        "system-ui",
        "Segoe UI",
        "sans-serif",
    ],
    weight_regular: 400,
    weight_medium: 500,
    weight_semibold: 600,
    default_tracking_em: -0.006,
    workspace_tracking_em: 0.01,
    feature_settings: &["cv05", "calt"],
};

/// Shared geometry constants, in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GeometryTokens {
    pub radius_sm: f32,
    pub radius_md: f32,
    pub radius_lg: f32,
    pub radius_full: f32,
    pub control_height_sm: f32,
    pub control_height_md: f32,
    pub control_height_lg: f32,
    pub focus_ring_width: f32,
    pub focus_ring_offset: f32,
}

pub const GEOMETRY: GeometryTokens = GeometryTokens {
    radius_sm: 6.0,
    radius_md: 8.0,
    radius_lg: 12.0,
    radius_full: 9_999.0,
    control_height_sm: 28.0,
    control_height_md: 32.0,
    control_height_lg: 36.0,
    focus_ring_width: 2.0,
    focus_ring_offset: -2.0,
};

/// Opacity of the shared inset focus stroke in native and embedded fields.
pub const FOCUS_RING_ALPHA: f32 = 0.55;

/// Millisecond vocabulary from the baseline. Animations use only these tiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MotionTokens {
    pub instant: u64,
    pub tooltip_delay: u64,
    pub tooltip_dense_delay: u64,
    pub view_fade: u64,
    pub fast: u64,
    pub disclosure: u64,
    pub standard: u64,
    pub morph: u64,
    pub deliberate: u64,
    pub segmented_spring: u64,
    pub segmented_fast_spring: u64,
}

pub const MOTION: MotionTokens = MotionTokens {
    instant: 80,
    tooltip_delay: 120,
    tooltip_dense_delay: 150,
    view_fade: 120,
    fast: 150,
    disclosure: 160,
    standard: 200,
    morph: 240,
    deliberate: 300,
    segmented_spring: 220,
    segmented_fast_spring: 100,
};

/// A discrete icon sizing vocabulary for the GPUI icon layer.
/// Chro's pinned renderer overwhelmingly uses the compact 12/14/16px tiers;
/// keeping them named prevents one-off sizes from slowly changing alignment.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum IconSize {
    Indicator,
    XSmall,
    Small,
    #[default]
    Medium,
    XLarge,
    Custom(f32),
}

impl IconSize {
    pub const fn pixels(self) -> f32 {
        match self {
            Self::Indicator => 10.0,
            Self::XSmall => 12.0,
            Self::Small => 14.0,
            Self::Medium => 16.0,
            Self::XLarge => 48.0,
            Self::Custom(pixels) => pixels,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum IconStyle {
    Outline { viewbox_stroke_width: f32 },
    Solid,
    Brand,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OpticalOffset {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum OpticalProfile {
    Centered,
    CompactRaised,
    CompactLowered,
}

impl OpticalProfile {
    const fn offset(self, size: f32) -> OpticalOffset {
        let compact = if size <= 10.0 {
            1.0
        } else if size <= 14.0 {
            0.5
        } else {
            0.0
        };
        match self {
            Self::Centered => OpticalOffset { x: 0.0, y: 0.0 },
            Self::CompactRaised => OpticalOffset {
                x: 0.0,
                y: -compact,
            },
            Self::CompactLowered => OpticalOffset { x: 0.0, y: compact },
        }
    }
}

macro_rules! icon_names {
    ($($variant:ident => $asset:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum IconName {
            $($variant),+
        }

        impl IconName {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub const fn asset_name(self) -> &'static str {
                match self {
                    $(Self::$variant => $asset),+
                }
            }

            pub fn from_asset_name(value: &str) -> Option<Self> {
                match value {
                    $($asset => Some(Self::$variant)),+,
                    _ => None,
                }
            }
        }
    };
}

icon_names! {
    Archive => "archive",
    ArrowDown => "arrow-down",
    ArrowDownUp => "arrow-down-up",
    ArrowLeft => "arrow-left",
    ArrowRight => "arrow-right",
    ArrowUp => "arrow-up",
    Asterisk => "asterisk",
    AudioLines => "audio-lines",
    Mic => "mic",
    BookOpen => "book-open",
    CalendarCheck => "calendar-check",
    Check => "check",
    ChevronDown => "chevron-down",
    ChevronLeft => "chevron-left",
    ChevronRight => "chevron-right",
    ChevronRightThin => "chevron-right-thin",
    ChevronUp => "chevron-up",
    ChevronsDownUp => "chevrons-down-up",
    Circle => "circle",
    CircleAlert => "circle-alert",
    CircleFilled => "circle-filled",
    CircleHelp => "circle-help",
    CircleSlash => "circle-slash",
    CircleCheck => "circle-check",
    CircleX => "circle-x",
    CircleMinus => "circle-minus",
    Clock => "clock",
    Claude => "claude",
    Code => "code",
    Copy => "copy",
    Ellipsis => "ellipsis",
    ExternalLink => "external-link",
    Eye => "eye",
    EyeOff => "eye-off",
    FileDiff => "file-diff",
    FileText => "file-text",
    Fold => "fold",
    Folder => "folder",
    FolderOpen => "folder-open",
    FolderPlus => "folder-plus",
    FolderTree => "folder-tree",
    GitBranch => "git-branch",
    Grok => "grok",
    Hermes => "hermes",
    House => "house",
    Image => "image",
    InboxTray => "inbox-tray",
    TitlebarInbox => "titlebar-inbox",
    Laptop => "laptop",
    Link => "link",
    List => "list",
    ListFilter => "list-filter",
    ListTree => "list-tree",
    Loader => "loader",
    LoadingDot => "loading-dot",
    Maximize2 => "maximize-2",
    MessagesSquare => "messages-square",
    Minimize2 => "minimize-2",
    Minus => "minus",
    Monitor => "monitor",
    NavigationDown => "navigation-down",
    OpenAi => "openai",
    PanelLeft => "panel-left",
    Pi => "pi",
    PanelRight => "panel-right",
    Pause => "pause",
    Pencil => "pencil",
    Pin => "pin",
    PinFilled => "pin-filled",
    PinOff => "pin-off",
    Play => "play",
    Plus => "plus",
    RefreshCw => "refresh-cw",
    RotateCcw => "rotate-ccw",
    Scan => "scan",
    Search => "search",
    Server => "server",
    Settings => "settings",
    Shrink => "shrink",
    SlidersHorizontal => "sliders-horizontal",
    Hourglass => "hourglass",
    GripVertical => "grip-vertical",
    ListPlus => "list-plus",
    SendHorizontal => "send-horizontal",
    Sparkles => "sparkles",
    Square => "square",
    SquarePen => "square-pen",
    Terminal => "terminal",
    Trash2 => "trash-2",
    TriangleAlert => "triangle-alert",
    Type => "type",
    X => "x",
    Cloud => "cloud",
    CloudDownload => "cloud-download",
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IconSpec {
    pub name: IconName,
    pub style: IconStyle,
    optical_profile: OpticalProfile,
}

impl IconSpec {
    pub const fn asset_name(self) -> &'static str {
        self.name.asset_name()
    }

    pub const fn metrics(self, size: IconSize) -> IconMetrics {
        let pixels = size.pixels();
        IconMetrics {
            pixels,
            effective_stroke_width: match self.style {
                IconStyle::Outline {
                    viewbox_stroke_width,
                } => viewbox_stroke_width * pixels / 24.0,
                IconStyle::Solid | IconStyle::Brand => 0.0,
            },
            offset: self.optical_profile.offset(pixels),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IconMetrics {
    pub pixels: f32,
    pub effective_stroke_width: f32,
    pub offset: OpticalOffset,
}

pub fn icon_spec(name: IconName) -> IconSpec {
    let style = match name {
        IconName::CircleFilled | IconName::PinFilled => IconStyle::Solid,
        IconName::Claude | IconName::OpenAi | IconName::Grok | IconName::Hermes | IconName::Pi => {
            IconStyle::Brand
        }
        IconName::ChevronRightThin => IconStyle::Outline {
            viewbox_stroke_width: 1.5,
        },
        IconName::LoadingDot => IconStyle::Outline {
            viewbox_stroke_width: 4.0,
        },
        _ => IconStyle::Outline {
            viewbox_stroke_width: 2.0,
        },
    };
    let optical_profile = match name {
        IconName::Pencil | IconName::Pin | IconName::PinFilled | IconName::PinOff => {
            OpticalProfile::CompactRaised
        }
        IconName::Folder
        | IconName::FolderOpen
        | IconName::FolderPlus
        | IconName::FileDiff
        | IconName::FileText
        | IconName::TriangleAlert => OpticalProfile::CompactLowered,
        _ => OpticalProfile::Centered,
    };
    IconSpec {
        name,
        style,
        optical_profile,
    }
}

pub fn icon_spec_by_asset_name(value: &str) -> Option<IconSpec> {
    IconName::from_asset_name(value).map(icon_spec)
}

/// Inputs common to every interactive primitive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ControlState {
    pub hovered: bool,
    pub pressed: bool,
    pub focused: bool,
    pub disabled: bool,
    pub loading: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ControlVisualState {
    Disabled,
    Loading,
    Pressed,
    Focused,
    Hovered,
    #[default]
    Idle,
}

impl ControlState {
    /// Resolve overlapping state using the same priority everywhere.
    pub const fn visual(self) -> ControlVisualState {
        if self.disabled {
            ControlVisualState::Disabled
        } else if self.loading {
            ControlVisualState::Loading
        } else if self.pressed {
            ControlVisualState::Pressed
        } else if self.focused {
            ControlVisualState::Focused
        } else if self.hovered {
            ControlVisualState::Hovered
        } else {
            ControlVisualState::Idle
        }
    }

    pub const fn accepts_input(self) -> bool {
        !self.disabled && !self.loading
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonVariant {
    #[default]
    Primary,
    Destructive,
    Outline,
    Secondary,
    Ghost,
    Link,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ControlSize {
    #[default]
    Medium,
    Small,
    Large,
    Icon,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SemanticRole {
    Transparent,
    Background,
    Foreground,
    Primary,
    PrimaryForeground,
    Destructive,
    DestructiveForeground,
    Secondary,
    SecondaryForeground,
    Accent,
    Border,
    Ring,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ButtonLayout {
    pub height: f32,
    pub width: Option<f32>,
    pub padding_x: f32,
    pub padding_y: f32,
    pub font_size: f32,
    pub font_weight: u16,
}

impl ButtonLayout {
    /// Exact Tailwind geometry of the pinned `@chro/ui/button` variants.
    pub const fn for_size(size: ControlSize) -> Self {
        match size {
            ControlSize::Medium => Self {
                height: 36.0,
                width: None,
                padding_x: 16.0,
                padding_y: 8.0,
                font_size: 14.0,
                font_weight: 500,
            },
            ControlSize::Small => Self {
                height: 32.0,
                width: None,
                padding_x: 12.0,
                padding_y: 0.0,
                font_size: 12.0,
                font_weight: 500,
            },
            ControlSize::Large => Self {
                height: 40.0,
                width: None,
                padding_x: 32.0,
                padding_y: 0.0,
                font_size: 14.0,
                font_weight: 500,
            },
            ControlSize::Icon => Self {
                height: 36.0,
                width: Some(36.0),
                padding_x: 0.0,
                padding_y: 0.0,
                font_size: 14.0,
                font_weight: 500,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ButtonAppearance {
    pub background: SemanticRole,
    pub foreground: SemanticRole,
    pub border: Option<SemanticRole>,
    pub opacity: f32,
    pub underline: bool,
    pub focus_ring: bool,
    pub accepts_input: bool,
}

pub const fn button_appearance(variant: ButtonVariant, state: ControlState) -> ButtonAppearance {
    let (background, foreground, border, underline) = match variant {
        ButtonVariant::Primary => (
            SemanticRole::Primary,
            SemanticRole::PrimaryForeground,
            None,
            false,
        ),
        ButtonVariant::Destructive => (
            SemanticRole::Destructive,
            SemanticRole::DestructiveForeground,
            None,
            false,
        ),
        ButtonVariant::Outline => (
            if state.hovered {
                SemanticRole::Accent
            } else {
                SemanticRole::Transparent
            },
            SemanticRole::Foreground,
            Some(SemanticRole::Border),
            false,
        ),
        ButtonVariant::Secondary => (
            SemanticRole::Secondary,
            SemanticRole::SecondaryForeground,
            None,
            false,
        ),
        ButtonVariant::Ghost => (
            if state.hovered {
                SemanticRole::Accent
            } else {
                SemanticRole::Transparent
            },
            SemanticRole::Foreground,
            None,
            false,
        ),
        ButtonVariant::Link => (
            SemanticRole::Transparent,
            SemanticRole::Primary,
            None,
            state.hovered,
        ),
    };
    ButtonAppearance {
        background,
        foreground,
        border,
        opacity: if state.disabled || state.loading {
            0.5
        } else if state.pressed {
            0.82
        } else if state.hovered
            && matches!(variant, ButtonVariant::Primary | ButtonVariant::Destructive)
        {
            0.9
        } else if state.hovered && matches!(variant, ButtonVariant::Secondary) {
            0.8
        } else {
            1.0
        },
        underline,
        focus_ring: state.focused,
        accepts_input: state.accepts_input(),
    }
}

/// Geometry for the remaining pinned shadcn primitives. State and colors are
/// projected separately so GPUI text models and focus handles remain native.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PrimitiveGeometry {
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub radius: f32,
    pub padding_x: f32,
    pub padding_y: f32,
    pub border_width: f32,
}

pub const INPUT_GEOMETRY: PrimitiveGeometry = PrimitiveGeometry {
    width: None,
    height: Some(40.0),
    radius: 0.0,
    padding_x: 12.0,
    padding_y: 8.0,
    border_width: 1.0,
};
pub const SWITCH_GEOMETRY: PrimitiveGeometry = PrimitiveGeometry {
    width: Some(36.0),
    height: Some(20.0),
    radius: GEOMETRY.radius_full,
    padding_x: 0.0,
    padding_y: 0.0,
    border_width: 2.0,
};
pub const SWITCH_THUMB_DIAMETER: f32 = 16.0;
pub const SWITCH_THUMB_TRAVEL: f32 = 16.0;
pub const BADGE_GEOMETRY: PrimitiveGeometry = PrimitiveGeometry {
    width: None,
    height: None,
    radius: GEOMETRY.radius_sm,
    padding_x: 10.0,
    padding_y: 2.0,
    border_width: 1.0,
};
pub const CARD_GEOMETRY: PrimitiveGeometry = PrimitiveGeometry {
    width: None,
    height: None,
    radius: GEOMETRY.radius_md,
    padding_x: 24.0,
    padding_y: 24.0,
    border_width: 1.0,
};
pub const ALERT_GEOMETRY: PrimitiveGeometry = PrimitiveGeometry {
    width: None,
    height: None,
    radius: GEOMETRY.radius_md,
    padding_x: 16.0,
    padding_y: 12.0,
    border_width: 1.0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Axis {
    #[default]
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ItemRect {
    pub index: usize,
    pub top: f32,
    pub height: f32,
    pub left: f32,
    pub width: f32,
}

impl ItemRect {
    const fn start(self, axis: Axis) -> f32 {
        match axis {
            Axis::Horizontal => self.left,
            Axis::Vertical => self.top,
        }
    }

    const fn size(self, axis: Axis) -> f32 {
        match axis {
            Axis::Horizontal => self.width,
            Axis::Vertical => self.height,
        }
    }

    pub const fn expanded(self, amount: f32) -> Self {
        Self {
            index: self.index,
            top: self.top - amount,
            height: self.height + amount * 2.0,
            left: self.left - amount,
            width: self.width + amount * 2.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProximityLayout {
    pub axis: Axis,
    pub container_viewport_start: f32,
    pub container_scroll_offset: f32,
    pub container_border_offset: f32,
    pub container_layout_size: f32,
    pub container_visual_size: f32,
}

/// Exact layout-to-viewport projection used by the original proximity-hover
/// hook. Layout coordinates deliberately ignore ancestor transforms; the
/// measured visual/layout ratio maps them back into pointer coordinates.
pub fn proximity_index(
    pointer_viewport_position: f32,
    items: &[ItemRect],
    layout: ProximityLayout,
) -> Option<usize> {
    let scale = if layout.container_layout_size > 0.0 {
        layout.container_visual_size / layout.container_layout_size
    } else {
        1.0
    };
    let mut containing = None;
    let mut closest = None;
    let mut closest_distance = f32::INFINITY;
    for item in items {
        let start = layout.container_viewport_start
            + (layout.container_border_offset + item.start(layout.axis)
                - layout.container_scroll_offset)
                * scale;
        let size = item.size(layout.axis) * scale;
        let end = start + size;
        if pointer_viewport_position >= start && pointer_viewport_position <= end {
            containing = Some(item.index);
        }
        let distance = (pointer_viewport_position - (start + size / 2.0)).abs();
        if distance < closest_distance {
            closest_distance = distance;
            closest = Some(item.index);
        }
    }
    containing.or(closest)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SegmentedGeometry {
    pub track_padding: f32,
    pub track_gap: f32,
    pub segment_width: f32,
    pub segment_height: f32,
    pub icon_size: f32,
    pub inactive_stroke_width: f32,
    pub active_stroke_width: f32,
    pub focus_expansion: f32,
}

pub const SEGMENTED_GEOMETRY: SegmentedGeometry = SegmentedGeometry {
    track_padding: 4.0,
    track_gap: 2.0,
    segment_width: 32.0,
    segment_height: 28.0,
    icon_size: 16.0,
    inactive_stroke_width: 1.5,
    active_stroke_width: 2.0,
    focus_expansion: 2.0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SegmentedFocusCommand {
    Previous,
    Next,
    First,
    Last,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SegmentedControlState {
    pub item_count: usize,
    pub selected_index: Option<usize>,
    pub hovered_index: Option<usize>,
    pub focused_index: Option<usize>,
    pub pointer_inside: bool,
}

impl SegmentedControlState {
    pub const fn new(item_count: usize, selected_index: Option<usize>) -> Self {
        Self {
            item_count,
            selected_index: match selected_index {
                Some(index) if index < item_count => Some(index),
                _ => None,
            },
            hovered_index: None,
            focused_index: None,
            pointer_inside: false,
        }
    }

    pub fn pointer_moved(&mut self, index: Option<usize>) {
        self.pointer_inside = true;
        self.hovered_index = index.filter(|index| *index < self.item_count);
    }

    pub fn pointer_left(&mut self) {
        self.pointer_inside = false;
        self.hovered_index = None;
    }

    pub fn focus(&mut self, index: usize, focus_visible: bool) {
        if index >= self.item_count {
            return;
        }
        self.hovered_index = Some(index);
        self.focused_index = focus_visible.then_some(index);
    }

    pub fn blur(&mut self, related_target_inside: bool) {
        if related_target_inside {
            return;
        }
        self.focused_index = None;
        if !self.pointer_inside {
            self.hovered_index = None;
        }
    }

    pub fn move_focus(&mut self, current: usize, command: SegmentedFocusCommand) -> Option<usize> {
        let next = match command {
            SegmentedFocusCommand::Previous => roving_index(current, self.item_count, -1),
            SegmentedFocusCommand::Next => roving_index(current, self.item_count, 1),
            SegmentedFocusCommand::First => (self.item_count > 0).then_some(0),
            SegmentedFocusCommand::Last => self.item_count.checked_sub(1),
        }?;
        self.focus(next, true);
        Some(next)
    }

    pub fn select(&mut self, index: usize) -> bool {
        if index >= self.item_count || self.selected_index == Some(index) {
            return false;
        }
        self.selected_index = Some(index);
        true
    }

    pub fn icon_stroke_width(self, index: usize) -> f32 {
        if self.selected_index == Some(index) || self.hovered_index == Some(index) {
            SEGMENTED_GEOMETRY.active_stroke_width
        } else {
            SEGMENTED_GEOMETRY.inactive_stroke_width
        }
    }

    pub fn indicators(self, items: &[ItemRect]) -> SegmentedIndicators {
        let selected = self
            .selected_index
            .and_then(|index| items.iter().find(|item| item.index == index).copied());
        let hover = self
            .hovered_index
            .filter(|index| Some(*index) != self.selected_index)
            .and_then(|index| items.iter().find(|item| item.index == index).copied());
        let focus = self
            .focused_index
            .and_then(|index| items.iter().find(|item| item.index == index).copied())
            .map(|rect| rect.expanded(SEGMENTED_GEOMETRY.focus_expansion));
        SegmentedIndicators {
            selected,
            hover,
            focus,
            selected_opacity: if hover.is_some() { 0.85 } else { 1.0 },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SegmentedIndicators {
    pub selected: Option<ItemRect>,
    pub hover: Option<ItemRect>,
    pub focus: Option<ItemRect>,
    pub selected_opacity: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MotionCurve {
    Linear,
    EaseInOut,
    Spring { bounce: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotionPurpose {
    InstantFeedback,
    FastFade,
    Disclosure,
    Standard,
    Morph,
    Deliberate,
    SegmentedMove,
    SegmentedFast,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionSpec {
    pub duration_ms: u64,
    pub curve: MotionCurve,
}

pub const fn motion_spec(purpose: MotionPurpose, reduced_motion: bool) -> MotionSpec {
    if reduced_motion {
        return MotionSpec {
            duration_ms: 0,
            curve: MotionCurve::Linear,
        };
    }
    match purpose {
        MotionPurpose::InstantFeedback => MotionSpec {
            duration_ms: MOTION.instant,
            curve: MotionCurve::EaseInOut,
        },
        MotionPurpose::FastFade => MotionSpec {
            duration_ms: MOTION.fast,
            curve: MotionCurve::EaseInOut,
        },
        MotionPurpose::Disclosure => MotionSpec {
            duration_ms: MOTION.disclosure,
            curve: MotionCurve::EaseInOut,
        },
        MotionPurpose::Standard => MotionSpec {
            duration_ms: MOTION.standard,
            curve: MotionCurve::EaseInOut,
        },
        MotionPurpose::Morph => MotionSpec {
            duration_ms: MOTION.morph,
            curve: MotionCurve::EaseInOut,
        },
        MotionPurpose::Deliberate => MotionSpec {
            duration_ms: MOTION.deliberate,
            curve: MotionCurve::EaseInOut,
        },
        MotionPurpose::SegmentedMove => MotionSpec {
            duration_ms: MOTION.segmented_spring,
            curve: MotionCurve::Spring { bounce: 0.1 },
        },
        MotionPurpose::SegmentedFast => MotionSpec {
            duration_ms: MOTION.segmented_fast_spring,
            curve: MotionCurve::Spring { bounce: 0.0 },
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimedTransition {
    pub from: f32,
    pub to: f32,
    pub started_at_ms: u64,
    pub spec: MotionSpec,
}

impl TimedTransition {
    pub fn value_at(self, now_ms: u64) -> f32 {
        if self.spec.duration_ms == 0 {
            return self.to;
        }
        let elapsed_ms = now_ms.saturating_sub(self.started_at_ms);
        let progress = (elapsed_ms as f32 / self.spec.duration_ms as f32).clamp(0.0, 1.0);
        let eased = match self.spec.curve {
            MotionCurve::Linear => progress,
            MotionCurve::EaseInOut => progress * progress * (3.0 - 2.0 * progress),
            MotionCurve::Spring { bounce } => {
                framer_duration_spring_progress(self.spec.duration_ms, bounce, elapsed_ms)
            }
        };
        self.from + (self.to - self.from) * eased
    }

    pub fn finished(self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.started_at_ms) >= self.spec.duration_ms
    }
}

/// Framer Motion's duration/bounce spring solver, ported from the version
/// pinned by the original desktop. Keeping this here avoids replacing the
/// segmented pill's slight overshoot with a generic easing curve.
fn framer_duration_spring_progress(duration_ms: u64, bounce: f32, elapsed_ms: u64) -> f32 {
    if elapsed_ms >= duration_ms {
        return 1.0;
    }
    let duration_seconds = (duration_ms as f64 / 1_000.0).clamp(0.01, 10.0);
    let damping_ratio = (1.0 - f64::from(bounce)).clamp(0.05, 1.0);
    let velocity = 0.0;
    let safe_min = 0.001;
    let envelope = |frequency: f64| {
        if damping_ratio < 1.0 {
            let decay = frequency * damping_ratio;
            let angular = frequency * (1.0 - damping_ratio * damping_ratio).sqrt();
            safe_min - (decay - velocity) / angular * (-decay * duration_seconds).exp()
        } else {
            -safe_min
                + (-frequency * duration_seconds).exp()
                    * ((frequency - velocity) * duration_seconds + 1.0)
        }
    };
    let derivative = |frequency: f64| {
        if damping_ratio < 1.0 {
            let decay = frequency * damping_ratio;
            let delta = decay * duration_seconds;
            let d = delta * velocity + velocity;
            let e = damping_ratio.powi(2) * frequency.powi(2) * duration_seconds;
            let f = (-delta).exp();
            let g = frequency.powi(2) * (1.0 - damping_ratio * damping_ratio).sqrt();
            let factor = if -envelope(frequency) + safe_min > 0.0 {
                -1.0
            } else {
                1.0
            };
            factor * (d - e) * f / g
        } else {
            (-frequency * duration_seconds).exp()
                * (velocity - frequency)
                * duration_seconds.powi(2)
        }
    };
    let mut frequency = 5.0 / duration_seconds;
    for _ in 1..12 {
        frequency -= envelope(frequency) / derivative(frequency);
    }
    if !frequency.is_finite() {
        frequency = 10.0;
    }

    let elapsed = elapsed_ms as f64;
    let undamped_frequency_per_ms = frequency / 1_000.0;
    let progress = if damping_ratio < 1.0 {
        let angular = undamped_frequency_per_ms * (1.0 - damping_ratio * damping_ratio).sqrt();
        let envelope = (-damping_ratio * undamped_frequency_per_ms * elapsed).exp();
        1.0 - envelope
            * ((damping_ratio * undamped_frequency_per_ms / angular) * (angular * elapsed).sin()
                + (angular * elapsed).cos())
    } else {
        1.0 - (-undamped_frequency_per_ms * elapsed).exp()
            * (1.0 + undamped_frequency_per_ms * elapsed)
    };
    progress as f32
}

pub const SCROLLBAR_PADDING: f32 = 4.0;
pub const SCROLLBAR_MIN_THUMB: f32 = 24.0;
pub const SCROLLBAR_SHOW_DURATION_MS: u64 = 50;
pub const SCROLLBAR_HIDE_DELAY_MS: u64 = 1_000;
pub const SCROLLBAR_HIDE_DURATION_MS: u64 = 400;
pub const FOLLOW_BOTTOM_TOLERANCE: f32 = 50.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScrollbarVisibility {
    #[default]
    Auto,
    System,
    Always,
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollbarThumb {
    /// Offset inside the usable track (after outer padding).
    pub offset: f32,
    pub length: f32,
}

/// Compute a scrollbar thumb in any consistent unit (pixels, rows, bytes).
/// The track and result are pixels, while viewport/content/offset merely need
/// to share the same logical unit.
pub fn scrollbar_thumb(
    viewport_length: f32,
    content_length: f32,
    scroll_offset: f32,
    track_length: f32,
    min_thumb: f32,
) -> Option<ScrollbarThumb> {
    if viewport_length <= 0.0
        || content_length <= viewport_length
        || track_length <= 0.0
        || !viewport_length.is_finite()
        || !content_length.is_finite()
        || !scroll_offset.is_finite()
        || !track_length.is_finite()
    {
        return None;
    }
    let length = (track_length * viewport_length / content_length)
        .clamp(min_thumb.min(track_length), track_length);
    let maximum_offset = content_length - viewport_length;
    let progress = (scroll_offset / maximum_offset).clamp(0.0, 1.0);
    Some(ScrollbarThumb {
        offset: (track_length - length) * progress,
        length,
    })
}

/// Browser-compatible conversation-tail intent. Positive delta means the
/// user is scrolling upward in GPUI's coordinate system and unlocks the tail
/// immediately; downward input relocks only inside the 50px end tolerance.
pub fn follow_bottom_after_wheel(
    delta_y: f32,
    remaining_to_bottom: Option<f32>,
    tolerance: f32,
) -> Option<bool> {
    if delta_y == 0.0 {
        return None;
    }
    if delta_y > 0.0 {
        return Some(false);
    }
    Some(remaining_to_bottom.is_none_or(|remaining| remaining + delta_y <= tolerance))
}

/// Stable tail window for variable-height feeds. It keeps a bounded newest
/// slice mounted, pages older rows in fixed batches, preserves a fully
/// revealed feed across small live appends, and resets safely on truncation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TailVirtualWindow<const INITIAL: usize, const PAGE: usize> {
    visible_count: usize,
    total_count: usize,
}

impl<const INITIAL: usize, const PAGE: usize> Default for TailVirtualWindow<INITIAL, PAGE> {
    fn default() -> Self {
        Self {
            visible_count: 0,
            total_count: 0,
        }
    }
}

impl<const INITIAL: usize, const PAGE: usize> TailVirtualWindow<INITIAL, PAGE> {
    pub fn sync(&mut self, total_count: usize) {
        let previous_total = self.total_count;
        if total_count < previous_total {
            self.visible_count = total_count.min(INITIAL);
        } else if total_count > previous_total {
            let appended = total_count - previous_total;
            if self.visible_count >= previous_total && appended <= PAGE {
                self.visible_count = total_count;
            } else {
                self.visible_count = self
                    .visible_count
                    .max(total_count.min(INITIAL))
                    .min(total_count);
            }
        } else if total_count > 0 && self.visible_count == 0 {
            self.visible_count = total_count.min(INITIAL);
        }
        self.total_count = total_count;
    }

    pub fn reveal_older(&mut self) -> usize {
        let previous = self.visible_count;
        self.visible_count = self.total_count.min(self.visible_count + PAGE);
        self.visible_count - previous
    }

    pub fn reveal_all(&mut self) {
        self.visible_count = self.total_count;
    }

    pub const fn start_index(self) -> usize {
        self.total_count.saturating_sub(self.visible_count)
    }

    pub const fn visible_count(self) -> usize {
        self.visible_count
    }

    pub const fn total_count(self) -> usize {
        self.total_count
    }
}

/// Tracks which delayed tooltip is on screen.
///
/// Pointer *leave* is not a dependable signal: an element that stops being
/// rendered while the pointer is over it never reports a leave, and a tooltip
/// waiting for that leave is stranded on screen forever. So hovering is proven
/// the other way around - the hovered element re-asserts itself on every
/// pointer move, and a tooltip nobody asserts any more is dropped.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TooltipTracker {
    target: Option<String>,
    visible: Option<String>,
    /// A trigger that was pressed while its tooltip was up. It stays quiet
    /// until the pointer leaves it, which the host reports by rectangle for the
    /// same reason leave events are not trusted anywhere else here.
    suppressed: Option<String>,
    generation: u64,
    pointer_ticks: u64,
    asserted_tick: u64,
}

impl TooltipTracker {
    /// Records that `text`'s element is under the pointer. Returns the
    /// generation to reveal after the show delay when this starts a new
    /// tooltip, and `None` while the same tooltip stays hovered.
    pub fn hovered(&mut self, text: &str) -> Option<u64> {
        self.asserted_tick = self.pointer_ticks;
        if self.suppressed.as_deref() == Some(text) {
            // Keep the pressed trigger as the target so it goes on publishing
            // its rectangle, which is how the pointer's exit is noticed.
            self.target = Some(text.to_owned());
            return None;
        }
        if self.target.as_deref() == Some(text) {
            return None;
        }
        self.target = Some(text.to_owned());
        self.visible = None;
        self.suppressed = None;
        self.generation = self.generation.wrapping_add(1);
        Some(self.generation)
    }

    /// Shows the tooltip whose show delay just elapsed. Returns whether that
    /// changed what is on screen; a superseded generation shows nothing.
    pub fn reveal(&mut self, generation: u64) -> bool {
        if self.generation != generation || self.visible == self.target {
            return false;
        }
        self.visible = self.target.clone();
        self.visible.is_some()
    }

    /// Advances the liveness clock by one pointer move. Returns whether a
    /// tooltip left the screen because its element stopped asserting hover.
    pub fn pointer_moved(&mut self) -> bool {
        self.pointer_ticks = self.pointer_ticks.wrapping_add(1);
        if self.target.is_none() || self.pointer_ticks.wrapping_sub(self.asserted_tick) <= 1 {
            return false;
        }
        self.clear()
    }

    /// Closes the tooltip because its own trigger was pressed, and keeps it
    /// closed while the pointer stays on that trigger: pressing a button is an
    /// answer to the tooltip's question, so it must not blink straight back.
    /// Returns whether that changed what is on screen.
    pub fn pressed(&mut self) -> bool {
        let Some(target) = self.target.clone() else {
            return false;
        };
        self.generation = self.generation.wrapping_add(1);
        self.suppressed = Some(target);
        self.visible.take().is_some()
    }

    /// Re-arms a pressed trigger once the pointer has left it. Returns whether
    /// there was a suppression to lift.
    pub fn pointer_left_trigger(&mut self) -> bool {
        if self.suppressed.take().is_none() {
            return false;
        }
        self.target = None;
        true
    }

    /// Drops the tooltip immediately, e.g. when a menu takes over the pointer.
    /// Returns whether that changed what is on screen.
    pub fn clear(&mut self) -> bool {
        self.generation = self.generation.wrapping_add(1);
        self.target = None;
        self.suppressed = None;
        self.visible.take().is_some()
    }

    pub fn visible(&self) -> Option<&str> {
        self.visible.as_deref()
    }

    /// The text of the element under the pointer, whether or not its delay has
    /// elapsed. The hovered element uses this to publish its own rectangle, so
    /// the tooltip is anchored to the trigger instead of to the pointer.
    pub fn target(&self) -> Option<&str> {
        self.target.as_deref()
    }
}

/// The tooltip surface from the baseline: an 11px medium label in a 6px-radius
/// panel, 6px off the trigger, with an 11x6 arrow pointing back at it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TooltipGeometry {
    pub padding_x: f32,
    pub padding_y: f32,
    pub radius: f32,
    pub border: f32,
    pub font_size: f32,
    pub line_height: f32,
    pub side_offset: f32,
    pub arrow_width: f32,
    pub arrow_height: f32,
    /// How far the panel slides out of its trigger as it fades in.
    pub enter_slide: f32,
}

pub const TOOLTIP_GEOMETRY: TooltipGeometry = TooltipGeometry {
    padding_x: 12.0,
    padding_y: 4.0,
    radius: 6.0,
    border: 1.0,
    font_size: 11.0,
    line_height: 16.5,
    side_offset: 6.0,
    arrow_width: 11.0,
    arrow_height: 6.0,
    enter_slide: 4.0,
};

impl TooltipGeometry {
    /// Outer height of a single-line tooltip.
    pub const fn height(self) -> f32 {
        self.line_height + 2.0 * (self.padding_y + self.border)
    }

    /// Outer width of a tooltip around a label of `label_width`.
    pub const fn width_for(self, label_width: f32) -> f32 {
        label_width + 2.0 * (self.padding_x + self.border)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TooltipPlacement {
    pub x: f32,
    pub y: f32,
    pub side: OverlaySide,
    /// Arrow offsets, relative to the tooltip's own top-left corner.
    pub arrow_x: f32,
    pub arrow_y: f32,
}

/// Places a tooltip against its trigger the way the baseline does: centered
/// below it, flipped above when it would leave the viewport, and with the
/// arrow staying on the trigger's center after the panel is collision-clamped.
pub fn place_tooltip(
    viewport: OverlayRect,
    trigger: OverlayRect,
    width: f32,
    height: f32,
) -> TooltipPlacement {
    let geometry = TOOLTIP_GEOMETRY;
    let placement = place_overlay(OverlayPlacementRequest {
        viewport,
        anchor: trigger,
        overlay_width: width,
        overlay_height: height,
        preferred_side: OverlaySide::Bottom,
        align: OverlayAlign::Center,
        side_offset: geometry.side_offset,
        collision_padding: 0.0,
    });
    let centered = (width - geometry.arrow_width) / 2.0;
    let span = width - geometry.arrow_width - 2.0 * geometry.radius;
    let arrow_x = if span <= 0.0 {
        centered
    } else {
        (trigger.x + trigger.width / 2.0 - placement.x - geometry.arrow_width / 2.0)
            .clamp(geometry.radius, geometry.radius + span)
    };
    TooltipPlacement {
        x: placement.x,
        y: placement.y,
        side: placement.side,
        arrow_x,
        arrow_y: if placement.side == OverlaySide::Top {
            height
        } else {
            -geometry.arrow_height
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl OverlayRect {
    pub const fn right(self) -> f32 {
        self.x + self.width
    }

    pub const fn bottom(self) -> f32 {
        self.y + self.height
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OverlaySide {
    Top,
    Right,
    #[default]
    Bottom,
    Left,
}

impl OverlaySide {
    const fn opposite(self) -> Self {
        match self {
            Self::Top => Self::Bottom,
            Self::Right => Self::Left,
            Self::Bottom => Self::Top,
            Self::Left => Self::Right,
        }
    }

    const fn is_vertical(self) -> bool {
        matches!(self, Self::Top | Self::Bottom)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OverlayAlign {
    Start,
    #[default]
    Center,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayPlacementRequest {
    pub viewport: OverlayRect,
    pub anchor: OverlayRect,
    pub overlay_width: f32,
    pub overlay_height: f32,
    pub preferred_side: OverlaySide,
    pub align: OverlayAlign,
    pub side_offset: f32,
    pub collision_padding: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayPlacement {
    pub x: f32,
    pub y: f32,
    pub side: OverlaySide,
    pub flipped: bool,
    pub clamped_x: bool,
    pub clamped_y: bool,
}

/// Radix-style side selection: keep the preferred side when it fits, flip to
/// its opposite when that fits, otherwise use the side with more main-axis
/// space. The cross axis is always collision-clamped to the viewport.
pub fn place_overlay(request: OverlayPlacementRequest) -> OverlayPlacement {
    let space = |side| match side {
        OverlaySide::Top => request.anchor.y - request.viewport.y - request.collision_padding,
        OverlaySide::Right => {
            request.viewport.right() - request.collision_padding - request.anchor.right()
        }
        OverlaySide::Bottom => {
            request.viewport.bottom() - request.collision_padding - request.anchor.bottom()
        }
        OverlaySide::Left => request.anchor.x - request.viewport.x - request.collision_padding,
    };
    let needed = |side: OverlaySide| {
        (if side.is_vertical() {
            request.overlay_height
        } else {
            request.overlay_width
        }) + request.side_offset
    };
    let opposite = request.preferred_side.opposite();
    let side = if space(request.preferred_side) >= needed(request.preferred_side) {
        request.preferred_side
    } else if space(opposite) >= needed(opposite) || space(opposite) > space(request.preferred_side)
    {
        opposite
    } else {
        request.preferred_side
    };

    let cross = |anchor_start: f32, anchor_size: f32, overlay_size: f32| match request.align {
        OverlayAlign::Start => anchor_start,
        OverlayAlign::Center => anchor_start + (anchor_size - overlay_size) / 2.0,
        OverlayAlign::End => anchor_start + anchor_size - overlay_size,
    };
    let (x, y) = match side {
        OverlaySide::Top => (
            cross(
                request.anchor.x,
                request.anchor.width,
                request.overlay_width,
            ),
            request.anchor.y - request.side_offset - request.overlay_height,
        ),
        OverlaySide::Right => (
            request.anchor.right() + request.side_offset,
            cross(
                request.anchor.y,
                request.anchor.height,
                request.overlay_height,
            ),
        ),
        OverlaySide::Bottom => (
            cross(
                request.anchor.x,
                request.anchor.width,
                request.overlay_width,
            ),
            request.anchor.bottom() + request.side_offset,
        ),
        OverlaySide::Left => (
            request.anchor.x - request.side_offset - request.overlay_width,
            cross(
                request.anchor.y,
                request.anchor.height,
                request.overlay_height,
            ),
        ),
    };
    let min_x = request.viewport.x + request.collision_padding;
    let min_y = request.viewport.y + request.collision_padding;
    let max_x =
        (request.viewport.right() - request.collision_padding - request.overlay_width).max(min_x);
    let max_y =
        (request.viewport.bottom() - request.collision_padding - request.overlay_height).max(min_y);
    let clamped_x = x.clamp(min_x, max_x);
    let clamped_y = y.clamp(min_y, max_y);
    OverlayPlacement {
        x: clamped_x,
        y: clamped_y,
        side,
        flipped: side != request.preferred_side,
        clamped_x: clamped_x != x,
        clamped_y: clamped_y != y,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayDismissReason {
    Escape,
    OutsidePointer,
    Selection,
    Programmatic,
}

/// Framework-neutral open/dismiss/focus-return state shared by popovers,
/// menus and dialogs. The host decides how a focus key maps to GPUI handles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlayState<FocusKey> {
    open: bool,
    return_focus: Option<FocusKey>,
    last_dismiss_reason: Option<OverlayDismissReason>,
}

impl<FocusKey> Default for OverlayState<FocusKey> {
    fn default() -> Self {
        Self {
            open: false,
            return_focus: None,
            last_dismiss_reason: None,
        }
    }
}

impl<FocusKey: Copy> OverlayState<FocusKey> {
    pub fn open(&mut self, return_focus: FocusKey) {
        self.open = true;
        self.return_focus = Some(return_focus);
        self.last_dismiss_reason = None;
    }

    pub fn dismiss(&mut self, reason: OverlayDismissReason) -> Option<FocusKey> {
        if !self.open {
            return None;
        }
        self.open = false;
        self.last_dismiss_reason = Some(reason);
        self.return_focus.take()
    }

    pub fn pointer_down(&mut self, inside_overlay: bool) -> Option<FocusKey> {
        (!inside_overlay)
            .then(|| self.dismiss(OverlayDismissReason::OutsidePointer))
            .flatten()
    }

    pub const fn is_open(self) -> bool {
        self.open
    }

    pub const fn last_dismiss_reason(self) -> Option<OverlayDismissReason> {
        self.last_dismiss_reason
    }
}

pub fn trapped_focus_index(
    current: Option<usize>,
    focusable_count: usize,
    backwards: bool,
) -> Option<usize> {
    if focusable_count == 0 {
        return None;
    }
    match current {
        Some(current) => roving_index(
            current.min(focusable_count - 1),
            focusable_count,
            if backwards { -1 } else { 1 },
        ),
        None if backwards => Some(focusable_count - 1),
        None => Some(0),
    }
}

/// Folds a string the way a browser lays out `white-space: normal` text: every
/// run of ASCII whitespace becomes one space and the ends are trimmed. Only the
/// characters CSS collapses are touched, so an ideographic space survives.
///
/// Rows that show one line of arbitrary text need this. GPUI shapes `\n` as a
/// hard break whatever the white-space style says, so a multi-line string in a
/// fixed-height row paints its extra lines over its neighbours instead of being
/// ellipsized away.
pub fn collapse_whitespace(text: &str) -> String {
    let mut folded = String::with_capacity(text.len());
    let mut pending_space = false;
    for character in text.chars() {
        if matches!(character, ' ' | '\t' | '\n' | '\r' | '\u{c}') {
            pending_space = !folded.is_empty();
            continue;
        }
        if pending_space {
            folded.push(' ');
            pending_space = false;
        }
        folded.push(character);
    }
    folded
}

/// Wrap-around focus movement shared by tablists, menus, and segmented controls.
pub const fn roving_index(current: usize, len: usize, delta: isize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let len = len as isize;
    Some((current as isize + delta).rem_euclid(len) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG 2 contrast ratio between two opaque colors.
    fn contrast(a: Color, b: Color) -> f32 {
        fn luminance(c: Color) -> f32 {
            let channel = |v: f32| {
                if v <= 0.039_28 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(c.red) + 0.7152 * channel(c.green) + 0.0722 * channel(c.blue)
        }
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn captions_read_over_the_dock_yet_stay_quieter_than_row_text() {
        for colors in [SemanticColors::LIGHT, SemanticColors::DARK] {
            let caption = contrast(colors.caption, colors.muted);
            assert!(
                caption >= 3.0,
                "caption contrast {caption:.2} on the dock surface"
            );
            assert!(
                caption < contrast(colors.muted_foreground, colors.muted),
                "a caption must stay quieter than the rows it labels"
            );
        }
    }

    #[test]
    fn one_line_rows_fold_the_whitespace_a_browser_would_collapse() {
        assert_eq!(
            collapse_whitespace("要素の無駄が多い\nいまの実装と\r\n存在意義を"),
            "要素の無駄が多い いまの実装と 存在意義を"
        );
        assert_eq!(collapse_whitespace("  padded \t \n text  "), "padded text");
        assert_eq!(collapse_whitespace("already one line"), "already one line");
        assert_eq!(collapse_whitespace(" \n\t "), "");
        assert_eq!(
            collapse_whitespace("全角\u{3000}空白は残す"),
            "全角\u{3000}空白は残す",
            "CSS collapses ASCII whitespace only"
        );
    }

    #[test]
    fn disabled_and_loading_precede_pointer_states() {
        let state = ControlState {
            hovered: true,
            pressed: true,
            focused: true,
            disabled: true,
            loading: true,
        };
        assert_eq!(state.visual(), ControlVisualState::Disabled);
        assert!(!state.accepts_input());
    }

    #[test]
    fn primitive_specs_match_the_pinned_shadcn_geometry_and_state_priority() {
        assert_eq!(ButtonLayout::for_size(ControlSize::Medium).height, 36.0);
        assert_eq!(ButtonLayout::for_size(ControlSize::Small).font_size, 12.0);
        assert_eq!(ButtonLayout::for_size(ControlSize::Large).padding_x, 32.0);
        assert_eq!(ButtonLayout::for_size(ControlSize::Icon).width, Some(36.0));
        assert_eq!(INPUT_GEOMETRY.height, Some(40.0));
        assert_eq!(SWITCH_GEOMETRY.width, Some(36.0));
        assert_eq!(SWITCH_THUMB_DIAMETER, 16.0);
        assert_eq!(BADGE_GEOMETRY.padding_x, 10.0);
        assert_eq!(CARD_GEOMETRY.padding_y, 24.0);

        let disabled_hover = button_appearance(
            ButtonVariant::Primary,
            ControlState {
                hovered: true,
                disabled: true,
                ..ControlState::default()
            },
        );
        assert_eq!(disabled_hover.opacity, 0.5);
        assert!(!disabled_hover.accepts_input);
        let outline_hover = button_appearance(
            ButtonVariant::Outline,
            ControlState {
                hovered: true,
                ..ControlState::default()
            },
        );
        assert_eq!(outline_hover.background, SemanticRole::Accent);
        assert_eq!(outline_hover.border, Some(SemanticRole::Border));
    }

    #[test]
    fn typography_uses_the_embedded_fonts_real_family_name() {
        assert_eq!(TYPOGRAPHY.primary_family, "Inter");
        assert_eq!(TYPOGRAPHY.feature_settings, &["cv05", "calt"]);
        assert!(TYPOGRAPHY.fallback_families.contains(&"Hiragino Sans"));
        assert_eq!(
            TYPOGRAPHY.fallback_families[..3],
            [
                TYPOGRAPHY.primary_family,
                TYPOGRAPHY.symbol_family,
                TYPOGRAPHY.japanese_family
            ],
            "symbols and Japanese resolve to bundled fonts before any system font"
        );
    }

    #[test]
    fn tooltip_shows_only_after_the_delay_elapses_for_its_own_generation() {
        let mut tracker = TooltipTracker::default();
        let generation = tracker.hovered("Toggle left sidebar").expect("new target");
        assert_eq!(tracker.visible(), None);
        assert!(tracker.reveal(generation));
        assert_eq!(tracker.visible(), Some("Toggle left sidebar"));
        assert!(!tracker.reveal(generation), "a reveal is not repeated");
    }

    #[test]
    fn tooltip_keeps_showing_while_its_element_asserts_hover_on_every_move() {
        let mut tracker = TooltipTracker::default();
        let generation = tracker.hovered("Push").expect("new target");
        assert!(tracker.reveal(generation));
        for _ in 0..10 {
            assert!(!tracker.pointer_moved());
            assert!(
                tracker.hovered("Push").is_none(),
                "same target keeps showing"
            );
        }
        assert_eq!(tracker.visible(), Some("Push"));
    }

    #[test]
    fn tooltip_leaves_when_its_element_stops_asserting_hover() {
        let mut tracker = TooltipTracker::default();
        let generation = tracker
            .hovered(".chro-context/shot.png")
            .expect("new target");
        assert!(tracker.reveal(generation));
        // The element vanished under the pointer, so no leave event ever
        // arrives: the missing assertions alone must retire the tooltip.
        assert!(!tracker.pointer_moved());
        assert!(tracker.pointer_moved());
        assert_eq!(tracker.visible(), None);
        assert!(!tracker.pointer_moved(), "an empty tracker stays quiet");
    }

    #[test]
    fn moving_to_another_element_replaces_the_tooltip_and_voids_the_old_delay() {
        let mut tracker = TooltipTracker::default();
        let first = tracker.hovered("Stage All").expect("new target");
        assert!(tracker.reveal(first));
        let second = tracker.hovered("Unstage All").expect("new target");
        assert_eq!(
            tracker.visible(),
            None,
            "the previous tooltip leaves at once"
        );
        assert!(
            !tracker.reveal(first),
            "the superseded delay reveals nothing"
        );
        assert!(tracker.reveal(second));
        assert_eq!(tracker.visible(), Some("Unstage All"));
    }

    #[test]
    fn clearing_reports_only_a_visible_tooltip_and_voids_the_pending_delay() {
        let mut tracker = TooltipTracker::default();
        let generation = tracker.hovered("Commit").expect("new target");
        assert!(!tracker.clear(), "nothing was on screen yet");
        assert!(!tracker.reveal(generation));
        let generation = tracker.hovered("Commit").expect("new target");
        assert!(tracker.reveal(generation));
        assert!(tracker.clear());
        assert_eq!(tracker.visible(), None);
    }

    #[test]
    fn pressing_the_trigger_closes_the_tooltip_until_the_pointer_leaves_it() {
        let mut tracker = TooltipTracker::default();
        let generation = tracker.hovered("New Session").expect("new target");
        assert!(tracker.reveal(generation));
        assert!(tracker.pressed(), "the click takes the tooltip off screen");
        assert_eq!(tracker.visible(), None);
        // Dragging off the button and back, or any move made with the button
        // held, must not bring the tooltip back either.
        for _ in 0..5 {
            tracker.pointer_moved();
            assert!(
                tracker.hovered("New Session").is_none(),
                "the pressed trigger stays quiet under the pointer"
            );
        }
        assert!(
            !tracker.reveal(generation),
            "the voided delay shows nothing"
        );
        assert_eq!(tracker.visible(), None);

        assert!(
            tracker.pointer_left_trigger(),
            "leaving the trigger re-arms it"
        );
        assert!(!tracker.pointer_left_trigger(), "and only once");
        let generation = tracker.hovered("New Session").expect("re-armed");
        assert!(tracker.reveal(generation));
        assert_eq!(tracker.visible(), Some("New Session"));

        // Moving straight onto a different trigger also drops the suppression.
        assert!(tracker.pressed());
        let generation = tracker.hovered("Search files").expect("new target");
        assert!(tracker.reveal(generation));
        assert_eq!(tracker.visible(), Some("Search files"));
        assert!(
            !tracker.pointer_left_trigger(),
            "nothing is suppressed any more"
        );
        assert!(
            !TooltipTracker::default().pressed(),
            "a press with nothing hovered changes nothing"
        );
    }

    #[test]
    fn tooltip_hangs_below_its_trigger_and_keeps_the_arrow_on_it_when_flipped_or_clamped() {
        let viewport = OverlayRect {
            x: 0.0,
            y: 0.0,
            width: 400.0,
            height: 300.0,
        };
        let icon_button = OverlayRect {
            x: 100.0,
            y: 40.0,
            width: 28.0,
            height: 28.0,
        };
        let width = TOOLTIP_GEOMETRY.width_for(68.0);
        let height = TOOLTIP_GEOMETRY.height();
        assert_eq!(width, 94.0);
        assert_eq!(height, 26.5);

        let below = place_tooltip(viewport, icon_button, width, height);
        assert_eq!(below.side, OverlaySide::Bottom);
        assert_eq!(below.x, 67.0, "centered on the trigger");
        assert_eq!(below.y, 74.0, "6px under the trigger");
        assert_eq!(below.arrow_y, -6.0, "the arrow sits above the panel");
        assert_eq!(below.arrow_x, 41.5, "and points back at the trigger");

        let low_button = OverlayRect {
            y: 262.0,
            ..icon_button
        };
        let flipped = place_tooltip(viewport, low_button, width, height);
        assert_eq!(flipped.side, OverlaySide::Top);
        assert_eq!(flipped.y, 262.0 - 6.0 - height);
        assert_eq!(flipped.arrow_y, height, "the arrow moves under the panel");

        let edge_button = OverlayRect {
            x: 380.0,
            y: 40.0,
            width: 16.0,
            height: 16.0,
        };
        let clamped = place_tooltip(viewport, edge_button, 120.0, height);
        assert_eq!(clamped.x, 280.0, "the panel stops at the viewport edge");
        assert_eq!(
            clamped.arrow_x, 102.5,
            "the arrow stays on the trigger, not on the panel's center"
        );

        let narrow = place_tooltip(viewport, edge_button, 16.0, height);
        assert_eq!(
            narrow.arrow_x, 2.5,
            "a panel narrower than two corners centers its arrow"
        );
    }

    #[test]
    fn overlay_flips_clamps_and_returns_focus_on_all_dismiss_paths() {
        let placement = place_overlay(OverlayPlacementRequest {
            viewport: OverlayRect {
                x: 0.0,
                y: 0.0,
                width: 320.0,
                height: 240.0,
            },
            anchor: OverlayRect {
                x: 286.0,
                y: 210.0,
                width: 24.0,
                height: 20.0,
            },
            overlay_width: 180.0,
            overlay_height: 120.0,
            preferred_side: OverlaySide::Bottom,
            align: OverlayAlign::Start,
            side_offset: 4.0,
            collision_padding: 8.0,
        });
        assert_eq!(placement.side, OverlaySide::Top);
        assert!(placement.flipped);
        assert_eq!(placement.x, 132.0);
        assert!(placement.clamped_x);
        assert_eq!(placement.y, 86.0);

        let mut state = OverlayState::default();
        state.open("composer");
        assert!(state.is_open());
        assert_eq!(state.pointer_down(true), None);
        assert_eq!(state.pointer_down(false), Some("composer"));
        assert_eq!(
            state.last_dismiss_reason(),
            Some(OverlayDismissReason::OutsidePointer)
        );
        assert_eq!(state.dismiss(OverlayDismissReason::Escape), None);

        assert_eq!(trapped_focus_index(None, 3, false), Some(0));
        assert_eq!(trapped_focus_index(None, 3, true), Some(2));
        assert_eq!(trapped_focus_index(Some(2), 3, false), Some(0));
    }

    #[test]
    fn roving_focus_wraps_both_directions() {
        assert_eq!(roving_index(2, 3, 1), Some(0));
        assert_eq!(roving_index(0, 3, -1), Some(2));
        assert_eq!(roving_index(0, 0, 1), None);
    }

    #[test]
    fn segmented_control_matches_proximity_keyboard_and_indicator_contract() {
        let items = [
            ItemRect {
                index: 0,
                top: 4.0,
                height: 28.0,
                left: 4.0,
                width: 32.0,
            },
            ItemRect {
                index: 1,
                top: 4.0,
                height: 28.0,
                left: 38.0,
                width: 32.0,
            },
        ];
        let layout = ProximityLayout {
            axis: Axis::Horizontal,
            container_viewport_start: 100.0,
            container_scroll_offset: 4.0,
            container_border_offset: 0.0,
            container_layout_size: 72.0,
            container_visual_size: 144.0,
        };
        assert_eq!(proximity_index(118.0, &items, layout), Some(0));
        assert_eq!(proximity_index(180.0, &items, layout), Some(1));

        let mut state = SegmentedControlState::new(2, Some(0));
        state.pointer_moved(Some(1));
        assert_eq!(state.icon_stroke_width(0), 2.0);
        assert_eq!(state.icon_stroke_width(1), 2.0);
        assert_eq!(state.indicators(&items).selected_opacity, 0.85);
        assert_eq!(state.move_focus(1, SegmentedFocusCommand::Next), Some(0));
        let indicators = state.indicators(&items);
        assert_eq!(indicators.selected, Some(items[0]));
        assert_eq!(indicators.hover, None);
        assert_eq!(
            indicators.focus,
            Some(ItemRect {
                index: 0,
                top: 2.0,
                height: 32.0,
                left: 2.0,
                width: 36.0,
            })
        );
        assert!(state.select(1));
        assert!(!state.select(1));
        state.pointer_left();
        state.blur(false);
        assert_eq!(state.hovered_index, None);
        assert_eq!(state.focused_index, None);
    }

    #[test]
    fn motion_vocabulary_and_spring_samples_match_the_pinned_framer_runtime() {
        assert_eq!(
            motion_spec(MotionPurpose::InstantFeedback, false).duration_ms,
            80
        );
        assert_eq!(motion_spec(MotionPurpose::FastFade, false).duration_ms, 150);
        assert_eq!(
            motion_spec(MotionPurpose::Disclosure, false).duration_ms,
            160
        );
        assert_eq!(motion_spec(MotionPurpose::Standard, false).duration_ms, 200);
        assert_eq!(motion_spec(MotionPurpose::Morph, false).duration_ms, 240);
        assert_eq!(
            motion_spec(MotionPurpose::Deliberate, false).duration_ms,
            300
        );
        assert_eq!(
            motion_spec(MotionPurpose::SegmentedMove, false),
            MotionSpec {
                duration_ms: 220,
                curve: MotionCurve::Spring { bounce: 0.1 },
            }
        );
        assert_eq!(
            motion_spec(MotionPurpose::SegmentedMove, true),
            MotionSpec {
                duration_ms: 0,
                curve: MotionCurve::Linear,
            }
        );

        let transition = TimedTransition {
            from: 0.0,
            to: 1.0,
            started_at_ms: 0,
            spec: motion_spec(MotionPurpose::SegmentedMove, false),
        };
        assert!((transition.value_at(55) - 0.666_154).abs() < 1e-6);
        assert!((transition.value_at(110) - 0.962_329_9).abs() < 1e-6);
        assert!((transition.value_at(165) - 1.000_613_2).abs() < 1e-6);
        assert_eq!(transition.value_at(220), 1.0);
        assert!(transition.finished(220));
    }

    #[test]
    fn scrolling_contract_preserves_tail_intent_anchor_and_thumb_geometry() {
        assert_eq!(
            follow_bottom_after_wheel(12.0, Some(0.0), FOLLOW_BOTTOM_TOLERANCE),
            Some(false)
        );
        assert_eq!(
            follow_bottom_after_wheel(-20.0, Some(69.0), FOLLOW_BOTTOM_TOLERANCE),
            Some(true)
        );
        assert_eq!(
            follow_bottom_after_wheel(-10.0, Some(80.0), FOLLOW_BOTTOM_TOLERANCE),
            Some(false)
        );
        assert_eq!(
            follow_bottom_after_wheel(0.0, Some(0.0), FOLLOW_BOTTOM_TOLERANCE),
            None
        );

        let top = scrollbar_thumb(24.0, 124.0, 0.0, 200.0, SCROLLBAR_MIN_THUMB).unwrap();
        assert_eq!(top.offset, 0.0);
        assert!((top.length - 38.709_68).abs() < 1e-5);
        let bottom = scrollbar_thumb(24.0, 124.0, 100.0, 200.0, SCROLLBAR_MIN_THUMB).unwrap();
        assert!((bottom.offset + bottom.length - 200.0).abs() < 1e-5);
        assert_eq!(scrollbar_thumb(10.0, 10.0, 0.0, 100.0, 24.0), None);

        let mut window = TailVirtualWindow::<120, 120>::default();
        window.sync(500);
        assert_eq!((window.start_index(), window.visible_count()), (380, 120));
        assert_eq!(window.reveal_older(), 120);
        assert_eq!((window.start_index(), window.visible_count()), (260, 240));
        window.sync(501);
        assert_eq!(window.visible_count(), 240);
        window.reveal_all();
        window.sync(502);
        assert_eq!(window.visible_count(), 502);
        window.sync(300);
        assert_eq!((window.start_index(), window.visible_count()), (180, 120));
    }

    #[test]
    fn light_shadow_is_cool_and_dark_shadow_is_black() {
        let light = SemanticColors::LIGHT.shadow;
        assert!(light.blue > light.green && light.green > light.red);
        assert_eq!(SemanticColors::DARK.shadow, Color::rgb(0, 0, 0));
    }

    #[test]
    fn canonical_light_tokens_do_not_drift() {
        assert_eq!(SemanticColors::LIGHT.primary, Color::rgb(12, 108, 190));
        assert_eq!(SemanticColors::LIGHT.border, Color::rgb(230, 232, 236));
        assert_eq!(TYPOGRAPHY.default_tracking_em, -0.006);
        assert_eq!(MOTION.segmented_spring, 220);
    }

    #[test]
    fn icon_registry_is_unique_and_covers_compact_optical_metrics() {
        let mut names = std::collections::HashSet::new();
        for name in IconName::ALL {
            assert!(names.insert(name.asset_name()));
            assert_eq!(IconName::from_asset_name(name.asset_name()), Some(*name));
        }
        assert!(names.contains("inbox-tray"));

        let pencil = icon_spec(IconName::Pencil).metrics(IconSize::XSmall);
        assert_eq!(pencil.pixels, 12.0);
        assert_eq!(pencil.effective_stroke_width, 1.0);
        assert_eq!(pencil.offset, OpticalOffset { x: 0.0, y: -0.5 });

        let folder = icon_spec(IconName::Folder).metrics(IconSize::Small);
        assert_eq!(folder.offset, OpticalOffset { x: 0.0, y: 0.5 });
        assert_eq!(icon_spec(IconName::OpenAi).style, IconStyle::Brand);
    }
}
