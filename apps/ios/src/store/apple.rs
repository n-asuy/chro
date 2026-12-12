//! The phone's `UserDefaults` and Keychain, with the keys, service and item
//! attributes the app's earlier releases wrote, so an update keeps them.
use super::{CredentialError, Defaults, TokenStore};
use core_foundation::base::{CFType, CFTypeRef, OSStatus, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::data::CFData;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::string::{CFString, CFStringRef};
use objc2_foundation::{NSData, NSString, NSUserDefaults};

/// The app's standard defaults.
pub struct UserDefaults;

impl Defaults for UserDefaults {
    fn data(&self, key: &str) -> Option<Vec<u8>> {
        let defaults = NSUserDefaults::standardUserDefaults();
        defaults
            .dataForKey(&NSString::from_str(key))
            .map(|data| data.to_vec())
    }

    fn set_data(&self, key: &str, value: &[u8]) {
        let defaults = NSUserDefaults::standardUserDefaults();
        let data = NSData::with_bytes(value);
        unsafe { defaults.setObject_forKey(Some(&data), &NSString::from_str(key)) };
    }

    fn string(&self, key: &str) -> Option<String> {
        let defaults = NSUserDefaults::standardUserDefaults();
        defaults
            .stringForKey(&NSString::from_str(key))
            .map(|s| s.to_string())
    }

    fn set_string(&self, key: &str, value: Option<&str>) {
        let defaults = NSUserDefaults::standardUserDefaults();
        let key = NSString::from_str(key);
        match value {
            Some(value) => unsafe {
                defaults.setObject_forKey(Some(&NSString::from_str(value)), &key)
            },
            None => defaults.removeObjectForKey(&key),
        }
    }
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecClass: CFStringRef;
    static kSecClassGenericPassword: CFStringRef;
    static kSecAttrService: CFStringRef;
    static kSecAttrAccount: CFStringRef;
    static kSecAttrAccessible: CFStringRef;
    static kSecAttrAccessibleWhenUnlockedThisDeviceOnly: CFStringRef;
    static kSecAttrSynchronizable: CFStringRef;
    static kSecUseDataProtectionKeychain: CFStringRef;
    static kSecValueData: CFStringRef;
    static kSecReturnData: CFStringRef;
    static kSecMatchLimit: CFStringRef;
    static kSecMatchLimitOne: CFStringRef;
    fn SecItemAdd(attributes: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
    fn SecItemCopyMatching(query: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
    fn SecItemDelete(query: CFDictionaryRef) -> OSStatus;
}

const ERR_SEC_SUCCESS: OSStatus = 0;
const ERR_SEC_ITEM_NOT_FOUND: OSStatus = -25300;
const ERR_SEC_INTERACTION_NOT_ALLOWED: OSStatus = -25308;

/// Device tokens in the Keychain, readable only while unlocked and never
/// synced or restored to another device.
pub struct KeychainTokenStore {
    service: String,
}

impl Default for KeychainTokenStore {
    fn default() -> Self {
        Self {
            service: "com.chro-ai.ios.device-token".into(),
        }
    }
}

fn key(name: CFStringRef) -> CFString {
    unsafe { CFString::wrap_under_get_rule(name) }
}

fn error(status: OSStatus) -> CredentialError {
    if status == ERR_SEC_INTERACTION_NOT_ALLOWED {
        CredentialError::TemporarilyUnavailable
    } else {
        CredentialError::Keychain(status)
    }
}

impl KeychainTokenStore {
    fn account(host_id: &str) -> String {
        format!("chro.host-token.{host_id}")
    }

    fn query(
        &self,
        host_id: &str,
        extra: Vec<(CFString, CFType)>,
    ) -> CFDictionary<CFString, CFType> {
        let mut pairs: Vec<(CFString, CFType)> = unsafe {
            vec![
                (key(kSecClass), key(kSecClassGenericPassword).as_CFType()),
                (
                    key(kSecAttrService),
                    CFString::new(&self.service).as_CFType(),
                ),
                (
                    key(kSecAttrAccount),
                    CFString::new(&Self::account(host_id)).as_CFType(),
                ),
                (
                    key(kSecUseDataProtectionKeychain),
                    CFBoolean::true_value().as_CFType(),
                ),
            ]
        };
        pairs.extend(extra);
        CFDictionary::from_CFType_pairs(&pairs)
    }
}

impl TokenStore for KeychainTokenStore {
    fn token(&self, host_id: &str) -> Result<Option<String>, CredentialError> {
        let query = unsafe {
            self.query(
                host_id,
                vec![
                    (key(kSecReturnData), CFBoolean::true_value().as_CFType()),
                    (key(kSecMatchLimit), key(kSecMatchLimitOne).as_CFType()),
                ],
            )
        };
        let mut result: CFTypeRef = std::ptr::null();
        let status = unsafe { SecItemCopyMatching(query.as_concrete_TypeRef(), &mut result) };
        match status {
            ERR_SEC_SUCCESS => {
                let data = unsafe { CFData::wrap_under_create_rule(result as _) };
                Ok(String::from_utf8(data.bytes().to_vec()).ok())
            }
            ERR_SEC_ITEM_NOT_FOUND => Ok(None),
            status => Err(error(status)),
        }
    }

    fn set_token(&self, token: &str, host_id: &str) -> Result<(), CredentialError> {
        // Replace rather than update so the accessibility class is always the current one.
        self.remove_token(host_id)?;
        let attributes = unsafe {
            self.query(
                host_id,
                vec![
                    (
                        key(kSecAttrAccessible),
                        key(kSecAttrAccessibleWhenUnlockedThisDeviceOnly).as_CFType(),
                    ),
                    (
                        key(kSecAttrSynchronizable),
                        CFBoolean::false_value().as_CFType(),
                    ),
                    (
                        key(kSecValueData),
                        CFData::from_buffer(token.as_bytes()).as_CFType(),
                    ),
                ],
            )
        };
        match unsafe { SecItemAdd(attributes.as_concrete_TypeRef(), std::ptr::null_mut()) } {
            ERR_SEC_SUCCESS => Ok(()),
            status => Err(error(status)),
        }
    }

    fn remove_token(&self, host_id: &str) -> Result<(), CredentialError> {
        let query = self.query(host_id, Vec::new());
        match unsafe { SecItemDelete(query.as_concrete_TypeRef()) } {
            ERR_SEC_SUCCESS | ERR_SEC_ITEM_NOT_FOUND => Ok(()),
            status => Err(error(status)),
        }
    }
}
