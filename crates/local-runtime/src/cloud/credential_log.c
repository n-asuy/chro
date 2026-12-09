#include <mach-o/ldsyms.h>
#include <os/log.h>

// The cross-linked C++ runtime exports __dso_handle as a data object, while
// the logging macros require the Mach-O image header. This shim is linked
// statically into executables, so use the SDK's executable header symbol.
#define __dso_handle (*(struct mach_header *)(void *)&_mh_execute_header)

bool chro_log_credential_service(const char *service) {
    os_log_t logger = os_log_create("com.chro-ai.desktop.credentials", "keychain");
    bool enabled = os_log_type_enabled(logger, OS_LOG_TYPE_DEFAULT);
    os_log_with_type(logger, OS_LOG_TYPE_DEFAULT,
                     "Cloud credential entry service=%{public}s", service);
    os_release(logger);
    return enabled;
}
