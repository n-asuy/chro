"""Check source or packaged disclosures against the reviewed device features."""

import plistlib
import sys
from pathlib import Path


def require(condition, message):
    if not condition:
        raise SystemExit(message)


app = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parents[1] / "bundle"
info = plistlib.loads((app / "Info.plist").read_bytes())
# Standard IETF algorithms (X25519, HKDF-SHA256, ChaCha20-Poly1305) outside the OS
# need no export documentation unless the app ships on the App Store in France,
# which is the exempt case this key declares.
require(info["ITSAppUsesNonExemptEncryption"] is False
        and "ITSEncryptionExportComplianceCode" not in info,
        "Review encryption disclosure")
permissions = {
    "NSCameraUsageDescription",
    "NSMicrophoneUsageDescription",
    "NSPhotoLibraryAddUsageDescription",
    "NSSpeechRecognitionUsageDescription",
    "NSLocalNetworkUsageDescription",
}
require({key for key in info if key.endswith("UsageDescription")} == permissions
        and all(info[key].strip() for key in permissions), "Review permission descriptions")
require("NSBonjourServices" not in info, "Pairing uses a direct socket")

privacy = plistlib.loads((app / "PrivacyInfo.xcprivacy").read_bytes())
require(privacy["NSPrivacyTracking"] is False and privacy["NSPrivacyTrackingDomains"] == [],
        "Review tracking disclosures")
reasons = {
    "NSPrivacyAccessedAPICategoryUserDefaults": ["CA92.1"],
    "NSPrivacyAccessedAPICategoryFileTimestamp": ["C617.1"],
}
apis = privacy["NSPrivacyAccessedAPITypes"]
require(len(apis) == len(reasons) and
        {a["NSPrivacyAccessedAPIType"]: a["NSPrivacyAccessedAPITypeReasons"]
         for a in apis} == reasons, "Review required reasons")

types = privacy["NSPrivacyCollectedDataTypes"]
expected = {"NSPrivacyCollectedDataType" + suffix for suffix in
            ("CustomerSupport", "OtherUserContent", "OtherDataTypes")}
require(len(types) == len(expected) and
        {item["NSPrivacyCollectedDataType"] for item in types} == expected,
        "Review feedback disclosures")
for item in types:
    require(item["NSPrivacyCollectedDataTypeLinked"] is False and
            item["NSPrivacyCollectedDataTypeTracking"] is False and
            item["NSPrivacyCollectedDataTypePurposes"] ==
            ["NSPrivacyCollectedDataTypePurposeAppFunctionality"],
            "Review feedback use")
