//! Language icons: Catppuccin's file icons for Zed (github.com/catppuccin/zed-icons at
//! f695ec0, MIT; its licence is `assets/languages/LICENSE`), unchanged. They keep their
//! own colours instead of taking the theme's tint: the Mocha flavour on dark themes,
//! Latte on light ones.
use super::ui_rems;
use gpui::{
    App, Asset, DevicePixels, ImageCacheError, Img, RenderImage, Styled as _, SvgSize, Window, img,
    size,
};
use std::sync::Arc;

/// The side of an icon in logical pixels: the grid the icons are drawn on.
const ICON_SIZE: f32 = 16.0;

/// Where the icons come from and their licence, for the licences Settings shows.
pub(super) const ATTRIBUTION: &str = concat!(
    "CATPPUCCIN ICONS FOR ZED (language icons, Mocha and Latte, unchanged)\n",
    "Source: https://github.com/catppuccin/zed-icons/tree/",
    "f695ec0d81d53d6776471c3d3cad702cf11670e3/icons\n\n",
    include_str!("../../assets/languages/LICENSE"),
);

/// Each icon's asset in both flavours, its display name, then extra fence tags and
/// suffixes not already covered by the highlighter.
macro_rules! language_icons {
    ($($icon:ident = $file:literal, $name:literal $(, $alias:literal)*;)*) => {
        /// A language Compi bundles an icon for.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(super) enum LanguageIcon {
            $($icon,)*
        }

        impl LanguageIcon {
            /// The language as a code block names it.
            pub(super) fn name(self) -> &'static str {
                match self {
                    $(Self::$icon => $name,)*
                }
            }

            pub(super) fn of(tag: &str) -> Option<Self> {
                const TAGS: &[(&str, LanguageIcon)] = &[
                    $(
                        ($name, LanguageIcon::$icon),
                        $(($alias, LanguageIcon::$icon),)*
                    )*
                ];
                TAGS.iter()
                    .find(|(known, _)| known.eq_ignore_ascii_case(tag))
                    .map(|(_, icon)| *icon)
            }

            /// The icon's path in the application's assets, for a dark or a light theme.
            fn path(self, dark: bool) -> &'static str {
                match (self, dark) {
                    $(
                        (Self::$icon, true) => concat!("languages/mocha/", $file, ".svg"),
                        (Self::$icon, false) => concat!("languages/latte/", $file, ".svg"),
                    )*
                }
            }
        }

        /// Every icon file by its path in the application's assets.
        const FILES: &[(&str, &[u8])] = &[
            $(
                (
                    concat!("languages/mocha/", $file, ".svg"),
                    include_bytes!(concat!("../../assets/languages/mocha/", $file, ".svg"))
                        .as_slice(),
                ),
                (
                    concat!("languages/latte/", $file, ".svg"),
                    include_bytes!(concat!("../../assets/languages/latte/", $file, ".svg"))
                        .as_slice(),
                ),
            )*
        ];
    };
}

language_icons! {
    Bash = "bash", "Shell", "bash";
    Batch = "batch", "Batch", "bat", "cmd";
    C = "c", "C";
    Clojure = "clojure", "Clojure", "clj", "cljs", "cljc";
    Cpp = "cpp", "C++", "cpp";
    CSharp = "csharp", "C#", "csharp", "cs", "csx";
    Css = "css", "CSS";
    Csv = "csv", "CSV", "tsv";
    Dart = "dart", "Dart";
    Diff = "diff", "Diff", "patch";
    Docker = "docker", "Docker", "dockerfile", "containerfile", "docker-compose";
    Elixir = "elixir", "Elixir", "ex", "exs", "eex", "heex";
    Env = "env", ".env", "env", "dotenv";
    Erlang = "erlang", "Erlang", "erl", "hrl";
    Go = "go", "Go";
    Gradle = "gradle", "Gradle";
    Graphql = "graphql", "GraphQL", "gql";
    Haskell = "haskell", "Haskell", "hs", "lhs";
    Html = "html", "HTML";
    Java = "java", "Java", "jsp";
    JavaScript = "javascript", "JavaScript";
    Jsx = "javascript-react", "JSX";
    Json = "json", "JSON", "json5";
    Julia = "julia", "Julia", "jl";
    Kotlin = "kotlin", "Kotlin", "kt", "kts";
    Less = "less", "Less";
    Lua = "lua", "Lua";
    Makefile = "makefile", "Makefile", "make", "mk", "gnumakefile";
    Markdown = "markdown", "Markdown";
    Mdx = "markdown-mdx", "MDX";
    Mermaid = "mermaid", "Mermaid", "mmd";
    Nix = "nix", "Nix";
    OCaml = "ocaml", "OCaml", "ml", "mli";
    Php = "php", "PHP";
    PowerShell = "powershell", "PowerShell", "pwsh", "ps1", "psm1", "psd1";
    Protobuf = "proto", "Protobuf", "proto", "proto3";
    Python = "python", "Python";
    R = "r", "R";
    Ruby = "ruby", "Ruby", "rb", "erb", "rbs";
    Rust = "rust", "Rust";
    Sass = "sass", "Sass", "scss";
    Sql = "database", "SQL", "pgsql", "postgres", "postgresql", "mysql", "sqlite", "plsql";
    Svelte = "svelte", "Svelte";
    Swift = "swift", "Swift", "swiftui";
    SwiftFormat = "swiftformat", "SwiftFormat", ".swiftformat";
    Terraform = "terraform", "Terraform", "tf", "tfvars", "tfstate", "tfbackend";
    Toml = "toml", "TOML";
    TypeScript = "typescript", "TypeScript";
    Tsx = "typescript-react", "TSX";
    Vue = "vue", "Vue";
    Xcode = "xcode", "Xcode", "xcodeproj", "xcworkspace", "xcconfig", "xcscheme", "xcsettings", "xcworkspacedata", "pbxproj";
    Xml = "xml", "XML", "xsd", "xsl", "xslt", "plist";
    Yaml = "yaml", "YAML";
    Zig = "zig", "Zig", "zon";
}

/// The icon file at `path`, for the application's assets.
pub(super) fn file(path: &str) -> Option<&'static [u8]> {
    FILES
        .iter()
        .find(|(known, _)| *known == path)
        .map(|(_, bytes)| *bytes)
}

impl LanguageIcon {
    /// Names that take precedence over the last suffix, including extensionless files.
    pub(super) fn named_file(name: &str) -> Option<Self> {
        let (stem, suffix) = name.split_once('.').unwrap_or((name, ""));
        if stem.eq_ignore_ascii_case("dockerfile") || stem.eq_ignore_ascii_case("containerfile") {
            return Some(Self::Docker);
        }
        if stem.is_empty() && suffix.split('.').next()?.eq_ignore_ascii_case("env") {
            return Some(Self::Env);
        }
        if stem.eq_ignore_ascii_case("makefile") || stem.eq_ignore_ascii_case("gnumakefile") {
            return Some(Self::Makefile);
        }
        if name.eq_ignore_ascii_case("gradlew")
            || name.eq_ignore_ascii_case("gradle.properties")
            || name.eq_ignore_ascii_case("gradle-wrapper.properties")
        {
            return Some(Self::Gradle);
        }
        let (base, extension) = name.rsplit_once('.')?;
        if (stem.eq_ignore_ascii_case("docker-compose") || stem.eq_ignore_ascii_case("compose"))
            && (extension.eq_ignore_ascii_case("yml") || extension.eq_ignore_ascii_case("yaml"))
        {
            return Some(Self::Docker);
        }
        let (_, kind) = base.rsplit_once('.')?;
        if extension.eq_ignore_ascii_case("kts") && kind.eq_ignore_ascii_case("gradle") {
            return Some(Self::Gradle);
        }
        if extension.eq_ignore_ascii_case("json")
            && (kind.eq_ignore_ascii_case("tf") || kind.eq_ignore_ascii_case("tfvars"))
        {
            return Some(Self::Terraform);
        }
        None
    }

    /// The icon at 16 px in its own colours, for a dark or a light theme.
    pub(super) fn image(self, dark: bool) -> Img {
        let path = self.path(dark);
        img(move |window: &mut Window, cx: &mut App| {
            let side = ui_rems(ICON_SIZE)
                .to_pixels(window.rem_size())
                .scale(window.scale_factor());
            let side = side.0.round().max(1.0) as u32;
            window.use_asset::<IconImage>(&(path, side), cx)
        })
        .flex_none()
        .size(ui_rems(ICON_SIZE))
    }
}

/// An icon file drawn for one size in device pixels. `img` given the file's path would
/// draw it once at 32 px and stretch that, which blurs above 200% scaling; drawn for
/// the pixels it covers, the 1 px outlines stay sharp at any scale.
enum IconImage {}

impl Asset for IconImage {
    /// The file's path in the application's assets and its side in device pixels.
    type Source = (&'static str, u32);
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        (path, side): Self::Source,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        let assets = cx.asset_source().clone();
        async move {
            let bytes = assets.load(path).ok().flatten().ok_or_else(|| {
                ImageCacheError::Asset(format!("Embedded resource not found: {path}").into())
            })?;
            let svg = renderer.parse_svg(&bytes)?;
            let side = DevicePixels(side as i32);
            Ok(renderer.render_parsed(&svg, SvgSize::Size(size(side, side)))?)
        }
    }
}
