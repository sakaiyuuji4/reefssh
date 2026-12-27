// Both disk-image launchers share this unprivileged, Chinese AppKit wizard.
#import <Cocoa/Cocoa.h>
#include <unistd.h>

static NSString *const AppID = @"io.github.sakaiyuuji4.reefssh";

static BOOL ask(NSString *title, NSString *message, NSString *button, BOOL offerFinish) {
    NSAlert *alert = [NSAlert new];
    alert.messageText = title;
    alert.informativeText = message;
    [alert addButtonWithTitle:button];
    if (offerFinish) [alert addButtonWithTitle:@"完成"];
    return [alert runModal] == NSAlertFirstButtonReturn;
}

static BOOL confirmErasure(void) {
    NSAlert *alert = [NSAlert new];
    alert.alertStyle = NSAlertStyleWarning;
    alert.messageText = @"确认永久删除当前账号的数据？";
    alert.informativeText = @"将清理 ~/Library/Application Support/ReefSSH 内的配置、历史、主机指纹、缓存和断点。此操作无法撤销，其他安装也会失去这些数据。";
    [alert addButtonWithTitle:@"取消"];
    [alert addButtonWithTitle:@"确认删除"];
    return [alert runModal] == NSAlertSecondButtonReturn;
}

static BOOL isRunning(void) {
    return [NSRunningApplication runningApplicationsWithBundleIdentifier:AppID].count != 0;
}

static NSString *quote(NSString *arg) {
    return [NSString stringWithFormat:@"'%@'",
        [arg stringByReplacingOccurrencesOfString:@"'" withString:@"'\\''"]];
}

static NSString *runTool(NSArray<NSString *> *arguments, BOOL admin) {
    NSString *helper = [NSBundle.mainBundle.bundlePath
        stringByAppendingPathComponent:@"Contents/Helpers/ReefInstallTool"];
    NSTask *task = [NSTask new];
    if (!admin) {
        task.executableURL = [NSURL fileURLWithPath:helper];
        task.arguments = arguments;
    } else {
        // Never execute a privileged binary directly from the source volume.
        // Stage one regular file privately and verify its build-time hash first.
        NSMutableString *script = [NSMutableString stringWithString:
            @"set -eu; umask 077; d=$(/usr/bin/mktemp -d /private/tmp/ReefSSH.XXXXXXXX); "
             "trap '/bin/rm -f \"$d/tool\"; /bin/rmdir \"$d\"' EXIT; "];
        [script appendFormat:@"/bin/cat %@ > \"$d/tool\"; ", quote(helper)];
        [script appendString:
            @"value=$(/usr/bin/env -i PATH=/usr/bin:/bin /usr/bin/shasum -a 256 < \"$d/tool\"); "
             "test \"${value%% *}\" = '" TOOL_SHA256 "' || exit 1; "
             "/bin/chmod 700 \"$d/tool\"; \"$d/tool\""];
        for (NSString *arg in arguments) [script appendFormat:@" %@", quote(arg)];
        task.executableURL = [NSURL fileURLWithPath:@"/usr/bin/osascript"];
        task.arguments = @[@"-e", @"on run argv",
                           @"-e", @"do shell script (item 1 of argv) with administrator privileges",
                           @"-e", @"end run", script];
    }
    NSPipe *pipe = [NSPipe pipe];
    task.standardError = pipe;
    NSError *error = nil;
    if (![task launchAndReturnError:&error]) return error.localizedDescription;
    NSData *output = [pipe.fileHandleForReading readDataToEndOfFile];
    [task waitUntilExit];
    if (task.terminationStatus == 0) return nil;
    NSString *text = [[NSString alloc] initWithData:output encoding:NSUTF8StringEncoding];
    return text.length ? text : @"请检查磁盘空间、文件权限和管理员授权。";
}

@interface Wizard : NSObject
@property BOOL uninstall;
@property(strong) NSButton *current;
@property(strong) NSButton *all;
@property(strong) NSButton *erase;
@property(strong) NSTextField *directory;
@property(strong) NSTextField *hint;
@end

@implementation Wizard
- (void)setFolder:(NSString *)path {
    self.directory.stringValue = path;
    self.directory.toolTip = path;
}

- (void)selectScope:(NSButton *)sender {
    BOOL all = sender == self.all;
    self.current.state = all ? NSControlStateValueOff : NSControlStateValueOn;
    self.all.state = all ? NSControlStateValueOn : NSControlStateValueOff;
    [self setFolder:all ? @"/Applications" :
        [NSHomeDirectory() stringByAppendingPathComponent:@"Applications"]];
    self.hint.stringValue = all
        ? @"本地磁盘的 Applications 目录，需要管理员权限"
        : @"个人目录，无需管理员权限";
}

- (void)choose:(id)sender {
    NSOpenPanel *picker = [NSOpenPanel openPanel];
    picker.canChooseFiles = NO;
    picker.canChooseDirectories = YES;
    picker.canCreateDirectories = !self.uninstall;
    picker.resolvesAliases = NO;
    picker.allowsMultipleSelection = NO;
    picker.prompt = @"选取";
    picker.message = self.uninstall ? @"请选择包含 ReefSSH.app 的文件夹" :
        @"请选择安装文件夹。选择其他磁盘的根目录将使用该磁盘的 Applications 文件夹。";
    picker.directoryURL = [NSURL fileURLWithPath:self.directory.stringValue isDirectory:YES];
    if ([picker runModal] != NSModalResponseOK) return;
    NSString *path = picker.URL.path;
    if (self.all.state == NSControlStateValueOn) {
        NSArray<NSString *> *parts = path.pathComponents;
        BOOL external = parts.count >= 3 && [parts[1] isEqualToString:@"Volumes"];
        if ([path isEqualToString:@"/"] || (external && parts.count == 3))
            path = [path stringByAppendingPathComponent:@"Applications"];
        NSString *base = external ? [NSString stringWithFormat:@"/Volumes/%@/Applications", parts[2]]
                                  : @"/Applications";
        if (![path isEqualToString:base] && ![path hasPrefix:[base stringByAppendingString:@"/"]]) {
            ask(@"请选择应用程序目录", self.hint.stringValue, @"好", NO);
            return;
        }
    } else if (![path isEqualToString:NSHomeDirectory()] &&
               ![path hasPrefix:[NSHomeDirectory() stringByAppendingString:@"/"]]) {
        ask(@"请选择个人文件夹", self.hint.stringValue, @"好", NO);
        return;
    }
    [self setFolder:path];
}

- (void)run {
    self.uninstall = [NSBundle.mainBundle.bundleIdentifier hasSuffix:@".uninstall"];
    NSAlert *dialog = [NSAlert new];
    dialog.messageText = self.uninstall ? @"卸载 ReefSSH" : @"安装 ReefSSH";
    dialog.informativeText = self.uninstall ?
        @"选择原安装范围和目录，默认保留数据。" : @"";
    NSView *panel = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, 430, self.uninstall ? 206 : 128)];
    CGFloat y = panel.frame.size.height;
    self.current = [NSButton radioButtonWithTitle:@"当前用户" target:self action:@selector(selectScope:)];
    self.all = [NSButton radioButtonWithTitle:@"所有用户" target:self action:@selector(selectScope:)];
    self.current.frame = NSMakeRect(0, y - 24, 125, 22);
    self.all.frame = NSMakeRect(136, y - 24, 125, 22);
    [panel addSubview:self.current];
    [panel addSubview:self.all];
    self.hint = [NSTextField wrappingLabelWithString:@""];
    self.hint.frame = NSMakeRect(0, y - 73, 430, 40);
    self.hint.textColor = NSColor.secondaryLabelColor;
    [panel addSubview:self.hint];
    self.directory = [NSTextField labelWithString:@""];
    self.directory.frame = NSMakeRect(0, y - 111, 327, 22);
    self.directory.selectable = YES;
    self.directory.lineBreakMode = NSLineBreakByTruncatingMiddle;
    [panel addSubview:self.directory];
    NSButton *choose = [NSButton buttonWithTitle:@"选择目录…" target:self action:@selector(choose:)];
    choose.frame = NSMakeRect(330, y - 115, 100, 32);
    [panel addSubview:choose];
    [self selectScope:self.current];
    if (self.uninstall) {
        self.erase = [NSButton checkboxWithTitle:@"同时删除当前账号的 ReefSSH 应用数据"
                                         target:nil action:NULL];
        self.erase.frame = NSMakeRect(0, 57, 430, 23);
        self.erase.state = NSControlStateValueOff;
        [panel addSubview:self.erase];
        NSTextField *warning = [NSTextField wrappingLabelWithString:
            @"删除后将丢失连接配置、命令历史、主机指纹、缓存和传输断点。不会清理其他账号或外部下载和插件。"];
        warning.frame = NSMakeRect(0, 0, 430, 50);
        warning.textColor = NSColor.secondaryLabelColor;
        [panel addSubview:warning];
    }
    dialog.accessoryView = panel;
    [dialog addButtonWithTitle:self.uninstall ? @"卸载" : @"安装"];
    [dialog addButtonWithTitle:@"取消"];
    while ([dialog runModal] == NSAlertFirstButtonReturn) {
        if (isRunning()) {
            ask(@"请先退出 ReefSSH", @"为保护现有文件，请结束所有会话并退出程序后重试。", @"好", NO);
            continue;
        }
        BOOL erase = self.uninstall && self.erase.state == NSControlStateValueOn;
        if (erase && !confirmErasure()) continue;
        NSString *path = self.directory.stringValue;
        NSString *payload = [NSBundle.mainBundle.bundlePath
            stringByAppendingPathComponent:@"Contents/Helpers/ReefSSH.app"];
        NSString *error = runTool(self.uninstall ? @[@"uninstall", path] : @[@"install", path, payload],
                                  self.all.state == NSControlStateValueOn);
        if (error) {
            ask(self.uninstall ? @"卸载未完成" : @"安装未完成", error, @"返回", NO);
            continue;
        }
        if (self.uninstall) {
            if (erase) error = isRunning() ? @"ReefSSH 正在运行，数据已保留。" : runTool(@[@"clean"], NO);
            ask(error ? @"应用已卸载，数据清理未完成" : @"卸载完成",
                error ?: (erase ? @"已清理当前账号的应用数据。" : @"已保留用户数据。"), @"完成", NO);
        } else {
            NSString *app = [path stringByAppendingPathComponent:@"ReefSSH.app"];
            if (ask(@"安装完成", app, @"立即打开", YES)) {
                // Launch from this normal user process, never from InstallTool.
                if (![NSWorkspace.sharedWorkspace openURL:[NSURL fileURLWithPath:app]])
                    ask(@"无法打开 ReefSSH", @"请在访达中打开应用并检查系统的安全提示。", @"好", NO);
            }
        }
        break;
    }
}
@end

int main(void) {
    @autoreleasepool {
        if (geteuid() == 0 || getuid() != geteuid()) return 1;
        NSApplication *app = NSApplication.sharedApplication;
        [app setActivationPolicy:NSApplicationActivationPolicyRegular];
        [app finishLaunching];
        [app activateIgnoringOtherApps:YES];
        [[Wizard new] run];
    }
    return 0;
}
