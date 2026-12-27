#import <Foundation/Foundation.h>
#import <FileProvider/FileProvider.h>
#include <limits.h>
#include <string.h>

// cargo 链接桌面库时还没有 Swift 目标文件，所以 App Group 路径由这段 C 代码提供。
static char cached_group_path[PATH_MAX];

const char *linkdisk_ios_app_group_path(void) {
    @autoreleasepool {
        NSURL *url = [[NSFileManager defaultManager]
            containerURLForSecurityApplicationGroupIdentifier:@"group.app.linkdisk.desktop"];
        if (url == nil) {
            return NULL;
        }
        const char *path = url.path.UTF8String;
        if (path == NULL) {
            return NULL;
        }
        strncpy(cached_group_path, path, sizeof(cached_group_path) - 1);
        cached_group_path[sizeof(cached_group_path) - 1] = '\0';
        return cached_group_path;
    }
}

void linkdisk_ios_register_file_provider(void) {
    @autoreleasepool {
        if (@available(iOS 16.0, *)) {
            NSString *language = NSLocale.preferredLanguages.firstObject ?: @"";
            NSString *title = [language hasPrefix:@"zh"] ? @"连盘" : @"LinkDisk";
            NSFileProviderDomain *domain =
                [[NSFileProviderDomain alloc] initWithIdentifier:@"linkdisk" displayName:title];
            [NSFileProviderManager addDomain:domain completionHandler:^(NSError *error) {
                (void)error;
            }];
        }
    }
}
