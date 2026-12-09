import Foundation

/// Web address recognition for agent output (web-address.ts). `chro-ai.com` is
/// a site and `README.md` a file though they share a shape, so the last label
/// decides: a curated set of top-level domains that file extensions do not collide with.
public enum WebAddress {
    private static let topLevelDomains: Set<String> = [
        // generic
        "com", "net", "org", "edu", "gov", "int", "info", "biz", "io", "ai", "dev", "app", "co", "cloud", "page", "site", "tech", "xyz",
        "blog", "wiki", "news", "live", "chat", "email", "link", "shop", "store", "studio", "design", "space", "world", "media", "systems",
        "tools", "me", "tv", "cc", "gg", "fm", "ly",
        // country
        "jp", "us", "uk", "ca", "au", "nz", "de", "fr", "it", "es", "nl", "be", "ch", "at", "se", "fi", "dk", "ie", "pt", "cz", "gr", "il",
        "tr", "ru", "cn", "kr", "tw", "hk", "sg", "in", "id", "th", "vn", "ph", "br", "mx", "za",
    ]

    private static func matches(_ text: String, _ pattern: String) -> Bool { text.range(of: pattern, options: .regularExpression) != nil }

    /// Host labels that read as a web host and end in a curated top-level domain.
    private static func isWebHost(_ host: String) -> Bool {
        let labels = host.lowercased().split(separator: ".", omittingEmptySubsequences: false).map(String.init)
        guard labels.count >= 2, labels.allSatisfy({ matches($0, "^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$") }) else { return false }
        return topLevelDomains.contains(labels[labels.count - 1])
    }

    /// The absolute web URL `value` reads as: an explicit `http(s)` one or an
    /// address without a scheme. Local paths, other schemes, `host:port` and
    /// bare file names are left to the path handling.
    public static func resolve(_ value: String) -> URL? {
        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, trimmed.count <= 512, !matches(trimmed, #"[\s`'"<>\\]"#) else { return nil }
        if matches(trimmed, "^(?i)https?://") {
            guard let url = URL(string: trimmed), let host = url.host(percentEncoded: false) else { return nil }
            return isWebHost(host) || host == "localhost" ? url : nil
        }
        guard !matches(trimmed, "^(?i)[a-z][a-z0-9+.-]*:"), !matches(trimmed, "^[/.~#]") else { return nil }
        let host = trimmed.split(omittingEmptySubsequences: false) { "/?#".contains($0) }.first.map(String.init) ?? ""
        return isWebHost(host) ? URL(string: "https://\(trimmed)") : nil
    }
}

/// Where a Markdown link goes (markdown.tsx `resolveSafeHref`).
public enum LinkDestination: Equatable, Sendable {
    /// An address the system opens: http(s), mailto or tel.
    case web(URL)
    /// A heading of the message itself.
    case anchor
    /// A path on the desktop: a link only once it is known to exist.
    case path(String)

    public init(_ href: String) {
        let trimmed = href.trimmingCharacters(in: .whitespacesAndNewlines)
        // `name:12` is shaped like a scheme but is a file and its line.
        let isPosition = trimmed.range(of: #"^[A-Za-z][A-Za-z0-9_+.-]*:\d+(?::\d+)?$"#, options: .regularExpression) != nil
        if !isPosition, trimmed.hasPrefix("#") {
            self = .anchor
        } else if !isPosition, let url = WebAddress.resolve(trimmed) {
            self = .web(url)
        } else if !isPosition, trimmed.range(of: "^(?i)(https?:|mailto:|tel:)", options: .regularExpression) != nil, let url = URL(string: trimmed) {
            self = .web(url)
        } else {
            self = .path(trimmed.removingPercentEncoding ?? trimmed)
        }
    }
}

/// Where an image an agent wrote into its reply is loaded from (markdown-image-source.ts).
public enum MarkdownImageSource: Equatable, Sendable, Hashable {
    /// Loads as written, from the web.
    case remote(URL)
    /// The bytes are in the message (`data:`).
    case inline(Data)
    /// An image the user attached: the canonical `.chro-context/<file>` path.
    case attached(String)
    /// Names its file outright: loads at once, and the load is the existence check.
    case absolute(String)
    /// Resolved like any other path reference first (`~` too: only resolution expands it).
    case relative(String)
    /// Nothing to load.
    case unusable

    public init(_ source: String) {
        let trimmed = source.trimmingCharacters(in: .whitespacesAndNewlines)
        func matches(_ text: String, _ pattern: String) -> Bool { text.range(of: pattern, options: .regularExpression) != nil }
        if matches(trimmed, "^(?i)https?://") {
            self = URL(string: trimmed).map(Self.remote) ?? .unusable
        } else if matches(trimmed, "^(?i)data:image/") {
            self = Self.inlineData(trimmed).map(Self.inline) ?? .unusable
        } else if let range = trimmed.range(of: #"(?:^|/)\.chro-context/[^/]+$"#, options: .regularExpression) {
            let path = trimmed[range]
            self = .attached(String(path.hasPrefix("/") ? path.dropFirst() : path))
        } else {
            let path = trimmed.removingPercentEncoding ?? trimmed
            if path.isEmpty { self = .unusable }
            else if matches(path, #"^(?:/(?!/)|[A-Za-z]:[\\/])"#) { self = .absolute(path) }
            else { self = .relative(path) }
        }
    }

    private static func inlineData(_ source: String) -> Data? {
        guard let comma = source.firstIndex(of: ",") else { return nil }
        let body = String(source[source.index(after: comma)...])
        if source[..<comma].lowercased().hasSuffix(";base64") {
            return Data(base64Encoded: body.removingPercentEncoding ?? body, options: .ignoreUnknownCharacters).flatMap { $0.isEmpty ? nil : $0 }
        }
        return (body.removingPercentEncoding ?? body).data(using: .utf8)
    }

    /// The chip's name for an image that cannot be shown (yet): the last path
    /// component of its caption, else of its source (markdown.tsx `truncatePath`).
    public static func chipLabel(alt: String, source: String) -> String {
        let label = !alt.isEmpty ? alt : !source.isEmpty ? source : "image"
        let name = label.components(separatedBy: "/").last ?? label
        return name.count <= 24 ? name : String(name.prefix(21)) + "..."
    }
}

/// How long to wait before asking again after requests that could not be made
/// (use-path-link.tsx): the desktop was busy, restarting or out of reach.
public enum RetryBackoff {
    public static func delay(afterFailures failures: Int) -> Duration {
        .seconds(min(1 << min(max(failures, 1) - 1, 5), 30))
    }
}
