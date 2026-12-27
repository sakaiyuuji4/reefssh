// Only this small, digest-pinned executable may run with administrator rights.
// All writes are relative to checked directory descriptors. No shell or plugins.
#include <CommonCrypto/CommonDigest.h>
#include <dirent.h>
#include <err.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <pwd.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <unistd.h>

#define APP "ReefSSH.app"
#define MARKER "Contents/Resources/ReefSSH.install"
#define DIRFLAGS (O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
#define READFLAGS (O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC)
typedef struct {
    const char *path;
    off_t size;
    unsigned char digest[CC_SHA256_DIGEST_LENGTH];
} Asset;
// Generated after signing the payload. Includes the signed installation marker.
#include "Manifest.h"

static bool shared;
static int stageParent = -1;
static int stageFD = -1;
static char stage[80];

static const char *home(void) {
    struct passwd *user = getpwuid(getuid());
    if (!user || user->pw_dir[0] != '/' || strlen(user->pw_dir) < 2)
        errx(1, "无法确认当前用户主目录");
    return user->pw_dir;
}

// Resolve each component without following links, including the final one.
static int folder(int parent, const char *name, bool create) {
    if (!*name || !strcmp(name, ".") || !strcmp(name, ".."))
        errx(1, "目录路径无效");
    if (create && mkdirat(parent, name, 0755) && errno != EEXIST)
        err(1, "无法创建应用程序目录");
    int fd = openat(parent, name, DIRFLAGS);
    if (fd < 0) err(1, "请检查目录是否存在，且不含符号链接");
    return fd;
}

static struct stat inspect(int fd) {
    struct stat st;
    if (fstat(fd, &st)) err(1, "无法检查目录或文件");
    return st;
}

static void requireAdminFolder(int fd) {
    struct stat st = inspect(fd);
    // macOS /Applications is normally root:admin (gid 80), mode 0775.
    if (st.st_uid != 0 || (st.st_mode & S_IWOTH) ||
        ((st.st_mode & S_IWGRP) && st.st_gid != 0 && st.st_gid != 80))
        errx(1, "所有用户安装需要由管理员管理的应用程序目录");
}

static int destination(const char *path, bool create) {
    if (!path || path[0] != '/' || strlen(path) >= PATH_MAX ||
        strstr(path, "//") || strpbrk(path, "\r\n"))
        errx(1, "请选择有效的绝对路径");
    char buf[PATH_MAX];
    strcpy(buf, path + 1);
    char *parts = buf;
    int fd = open("/", DIRFLAGS);
    if (fd < 0) err(1, "无法打开根目录");
    if (shared) {
        if (!strncmp(parts, "Volumes/", 8)) {
            parts += 8;
            char *volume = strsep(&parts, "/");
            int volumes = folder(fd, "Volumes", false);
            close(fd);
            fd = folder(volumes, volume, false);
            close(volumes);
            struct statfs fs;
            char expected[PATH_MAX];
            snprintf(expected, sizeof expected, "/Volumes/%s", volume);
            if (fstatfs(fd, &fs) || strcmp(fs.f_mntonname, expected) ||
                !(fs.f_flags & MNT_LOCAL) ||
                (fs.f_flags & (MNT_RDONLY | MNT_NOEXEC | MNT_IGNORE_OWNERSHIP)))
                errx(1, "请选择支持所有权管理、可写且可运行程序的本地磁盘");
            requireAdminFolder(fd);
        }
        if (!parts || strcmp(strsep(&parts, "/"), "Applications"))
            errx(1, "所有用户只能安装到应用程序目录");
        int apps = folder(fd, "Applications", create);
        close(fd);
        fd = apps;
        requireAdminFolder(fd);
    } else {
        const char *base = home();
        size_t n = strlen(base);
        if (strncmp(path, base, n) || (path[n] && path[n] != '/'))
            errx(1, "当前用户只能选择自己的主目录或其子目录");
        // The default ~/Applications may not exist on a new account.
        bool makeApps = create && !strcmp(path + n, "/Applications");
        while (parts) {
            char *part = strsep(&parts, "/");
            int next = folder(fd, part, makeApps && !parts);
            close(fd);
            fd = next;
        }
        if (inspect(fd).st_uid != getuid())
            errx(1, "请选择属于当前用户的文件夹");
        return fd;
    }
    while (parts) {
        char *part = strsep(&parts, "/");
        int next = folder(fd, part, false);
        requireAdminFolder(next);
        close(fd);
        fd = next;
    }
    return fd;
}

static const Asset *asset(const char *path) {
    for (const Asset *a = assets; a->path; ++a)
        if (!strcmp(path, a->path)) return a;
    return NULL;
}

static bool bundleDirectory(const char *path) {
    for (size_t i = 0; i < directoryCount; ++i)
        if (!strcmp(directories[i], path)) return true;
    return false;
}

static void verifyCopy(const Asset *a, int in, int out) {
    if (in < 0) err(1, "无法打开安装文件");
    struct stat st = inspect(in);
    if (!S_ISREG(st.st_mode) || st.st_size != a->size)
        errx(1, "安装文件类型或大小异常");
    CC_SHA256_CTX ctx;
    CC_SHA256_Init(&ctx);
    for (off_t left = a->size; left > 0;) {
        unsigned char buf[65536];
        size_t len = left > (off_t)sizeof buf ? sizeof buf : (size_t)left;
        ssize_t got = read(in, buf, len);
        if (got <= 0) errx(1, "读取安装文件失败");
        CC_SHA256_Update(&ctx, buf, (CC_LONG)got);
        if (out >= 0 && write(out, buf, (size_t)got) != got)
            err(1, "写入应用程序失败");
        left -= got;
    }
    unsigned char digest[CC_SHA256_DIGEST_LENGTH];
    CC_SHA256_Final(digest, &ctx);
    if (memcmp(digest, a->digest, sizeof digest))
        errx(1, "安装文件校验失败，请重新获取安装包");
    close(in);
    if (out >= 0 && close(out)) err(1, "写入应用程序失败");
}

// A former download location may no longer appear in connections.json.
// Never infer ownership from a containing directory alone.
static bool dataEntry(int parent, const char *prefix, const char *name,
                      int depth, const struct stat *st) {
    bool directory = S_ISDIR(st->st_mode);
    if (!directory && st->st_nlink != 1) return false;
    if (depth == 0) {
        if (directory) return !strcmp(name, "transfers") || !strcmp(name, "WebView");
        return !strcmp(name, "connections.json") ||
               (!strcmp(name, "connections.lock") && st->st_size == 0);
    }
    const char *hex = "0123456789abcdef";
    if (depth == 1)
        return !strcmp(prefix, "transfers") && directory &&
               strlen(name) == 64 && strspn(name, hex) == 64;
    if (depth != 2 || directory || strspn(name, hex) != 32 || name[32] != '.')
        return false;
    const char *extension = name + 33;
    if (!strcmp(extension, "lock")) return st->st_size == 0;
    char expected[80];
    if (!strcmp(extension, "json"))
        snprintf(expected, sizeof expected, "{\"key\":\"%.32s\",\"label\":", name);
    else if (!strcmp(extension, "q0") || !strcmp(extension, "q1"))
        strcpy(expected, "{\"pending\":");
    else return false;
    int fd = openat(parent, name, READFLAGS);
    if (fd < 0) return false;
    char bytes[sizeof expected];
    size_t length = strlen(expected);
    struct stat opened = inspect(fd);
    bool valid = st->st_dev == opened.st_dev && st->st_ino == opened.st_ino &&
                 read(fd, bytes, length) == (ssize_t)length &&
                 !memcmp(bytes, expected, length);
    close(fd);
    return valid;
}

// Check the complete tree before deletion and repeat checks while removing.
static void walk(int parent, const char *prefix, bool data, bool removeFiles, int depth) {
    if (depth > 64) errx(1, "目录层级过深");
    int copy = openat(parent, ".", DIRFLAGS);
    DIR *dir = copy < 0 ? NULL : fdopendir(copy);
    if (!dir) err(1, "无法检查文件夹");
    struct stat root = inspect(parent);
    for (;;) {
        errno = 0;
        struct dirent *entry = readdir(dir);
        if (!entry) {
            if (errno) err(1, "读取文件夹失败");
            break;
        }
        const char *name = entry->d_name;
        if (!strcmp(name, ".") || !strcmp(name, "..")) continue;
        struct stat st;
        if (fstatat(parent, name, &st, AT_SYMLINK_NOFOLLOW) ||
            st.st_uid != geteuid() || st.st_dev != root.st_dev ||
            (!S_ISDIR(st.st_mode) && !S_ISREG(st.st_mode)))
            errx(1, "发现链接、挂载点或不属于此安装的文件，已停止操作");
        char path[PATH_MAX];
        if (snprintf(path, sizeof path, "%s%s%s", prefix, depth ? "/" : "", name)
            >= (int)sizeof path) errx(1, "文件路径过长");
        bool isDir = S_ISDIR(st.st_mode);
        if (data) {
            if (!dataEntry(parent, prefix, name, depth, &st))
                errx(1, "存在无法确认归属的文件，已保留，请检查 ~/Library/Application Support/ReefSSH");
        } else if (isDir ? !bundleDirectory(path) : !asset(path)) {
            errx(1, "应用包中存在未知文件，已停止卸载");
        }
        if (isDir) {
            int child = folder(parent, name, false);
            struct stat opened = inspect(child);
            if (st.st_dev != opened.st_dev || st.st_ino != opened.st_ino)
                errx(1, "目录已变化，已停止操作");
            walk(child, path, data, removeFiles, depth + 1);
            close(child);
        }
        if (removeFiles && unlinkat(parent, name, isDir ? AT_REMOVEDIR : 0))
            err(1, "无法删除文件");
    }
    closedir(dir);
}

static void cleanup(void) {
    if (stageParent < 0) return;
    int fd = stageFD;
    if (fd < 0) return;
    // Staging paths are generated at build time. Never recurse into extra files.
    for (const Asset *a = assets; a->path; ++a) unlinkat(fd, a->path, 0);
    for (size_t i = directoryCount; i > 0; --i)
        unlinkat(fd, directories[i - 1], AT_REMOVEDIR);
    close(fd);
    unlinkat(stageParent, stage, AT_REMOVEDIR);
}

static void install(int parent, const char *source) {
    int src = open(source, DIRFLAGS);
    if (src < 0) err(1, "无法打开安装资源");
    snprintf(stage, sizeof stage, ".ReefSSH-%08x%08x%08x", arc4random(), arc4random(), arc4random());
    if (mkdirat(parent, stage, 0700)) err(1, "无法创建安装暂存目录");
    int fd = folder(parent, stage, false);
    struct stat st = inspect(fd);
    if (st.st_uid != geteuid() || (st.st_mode & 0077))
        errx(1, "无法确认安装暂存目录的安全权限");
    stageParent = parent;
    stageFD = fd;
    atexit(cleanup);
    for (size_t i = 0; i < directoryCount; ++i)
        if (mkdirat(fd, directories[i], 0755)) err(1, "创建应用目录失败");
    for (const Asset *a = assets; a->path; ++a) {
        mode_t mode = !strcmp(a->path, "Contents/MacOS/ReefSSH") ? 0755 : 0644;
        int out = openat(fd, a->path, O_CREAT | O_EXCL | O_WRONLY | O_NOFOLLOW, mode);
        if (out < 0) err(1, "创建安装文件失败");
        verifyCopy(a, openat(src, a->path, READFLAGS), out);
    }
    if (fchmod(fd, shared ? 0755 : 0700)) err(1, "无法设置应用程序权限");
    if (renameatx_np(parent, stage, parent, APP, RENAME_EXCL)) {
        if (errno == EEXIST) errx(1, "ReefSSH.app 已存在。升级请先卸载旧版并保留用户数据。");
        err(1, "发布应用程序失败");
    }
    stageParent = -1;
}

static void uninstall(int parent) {
    int fd = folder(parent, APP, false);
    struct stat st = inspect(fd);
    if (st.st_uid != geteuid() || st.st_dev != inspect(parent).st_dev)
        errx(1, "安装范围不匹配，或应用程序目录为挂载点");
    walk(fd, "", false, false, 0);
    verifyCopy(asset(MARKER), openat(fd, MARKER, READFLAGS), -1);
    walk(fd, "", false, true, 0);
    if (unlinkat(parent, APP, AT_REMOVEDIR)) err(1, "无法移除应用目录");
}

static void cleanDataAt(int parent) {
    if (shared) errx(1, "禁止以管理员身份清理用户数据");
    int fd = openat(parent, "ReefSSH", DIRFLAGS);
    if (fd < 0 && errno == ENOENT) return;
    if (fd < 0 || inspect(fd).st_uid != getuid() || inspect(fd).st_dev != inspect(parent).st_dev)
        errx(1, "数据目录权限异常或为链接，已保留");
    int lock = openat(fd, "connections.lock", READFLAGS);
    if (lock < 0 || !S_ISREG(inspect(lock).st_mode) || flock(lock, LOCK_EX | LOCK_NB))
        errx(1, "应用数据正在使用或未找到锁文件，已保留");
    walk(fd, "", true, false, 0);
    walk(fd, "", true, true, 0);
    if (unlinkat(parent, "ReefSSH", AT_REMOVEDIR)) err(1, "无法移除数据目录");
}

int main(int argc, char **argv) {
    shared = geteuid() == 0;
    umask(0022);
#ifdef REEF_CLEAN_TEST
    if (argc != 2 || shared) errx(1, "测试需要独立的临时目录");
    cleanDataAt(destination(argv[1], false));
#else
    if (argc == 2 && !strcmp(argv[1], "clean")) {
        char path[PATH_MAX];
        if (snprintf(path, sizeof path, "%s/Library/Application Support", home())
            >= (int)sizeof path) errx(1, "主目录路径过长");
        cleanDataAt(destination(path, false));
    } else if (argc == 4 && !strcmp(argv[1], "install")) {
        install(destination(argv[2], true), argv[3]);
    } else if (argc == 3 && !strcmp(argv[1], "uninstall")) {
        uninstall(destination(argv[2], false));
    } else {
        errx(1, "安装参数无效");
    }
#endif
    return 0;
}
