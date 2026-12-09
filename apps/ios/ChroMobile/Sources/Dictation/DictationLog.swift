import ChroLink
import os

/// Why a dictation did not start or ended early, for a device report
/// (`log collect`, Console). Never the words themselves.
enum DictationLog {
    static let log = Logger(subsystem: Diagnostics.subsystem, category: "dictation")
}
