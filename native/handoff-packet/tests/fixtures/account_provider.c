#define _GNU_SOURCE
#include <dirent.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

extern char **environ;

static int run_verifier(const char *program) {
    char *cwd = getcwd(NULL, 0);
    struct stat home, tmp;
    int descriptors[3], count = 0;
    if (access("verifier-descriptor", F_OK) == 0) {
#ifdef __APPLE__
        DIR *dir = opendir("/dev/fd");
#else
        DIR *dir = opendir("/proc/self/fd");
#endif
        if (!dir) return 96;
        for (struct dirent *entry; (entry = readdir(dir)); ) {
            char *end;
            long fd = strtol(entry->d_name, &end, 10);
            if (*end || fd == dirfd(dir)) continue;
            if (count < 3) descriptors[count] = (int)fd;
            count++;
        }
        closedir(dir);
    }
    FILE *env = fopen("verifier-env", "w");
    if (!env || !cwd || !getenv("HOME") || !getenv("TMPDIR") ||
        stat(getenv("HOME"), &home) || stat(getenv("TMPDIR"), &tmp)) return 97;
    fprintf(env, "%s\n%s\n%o\n%o\n", cwd, program,
            (unsigned)(home.st_mode & 0777), (unsigned)(tmp.st_mode & 0777));
    free(cwd);
    if (count) {
        fputs("fds=", env);
        if (count > 3) fprintf(env, "count=%d", count);
        else for (int fd = 0; fd < 3; fd++)
            for (int i = 0; i < count; i++) if (descriptors[i] == fd) fprintf(env, "%d,", fd);
        fputc('\n', env);
    }
    for (char **entry = environ; *entry; ++entry) fprintf(env, "%s\n", *entry);
    fclose(env);
    if (access("verifier-delay", F_OK) == 0) sleep(5);
    return access("verifier-fail", F_OK) == 0 ? 42 : 0;
}

static pid_t hold_pipes(void) {
    pid_t descendant = fork();
    if (descendant == 0) {
        alarm(5);
        // Removing the test-owned directory also releases the holder.
        while (access("provider-wire", F_OK) == 0) usleep(10000);
        _exit(0);
    }
    return descendant;
}

#ifdef ACTIVATION_FIXTURE
static char *activation_path(const char *image, const char *name) {
    const char *leaf = strrchr(image, '/');
    char *path = NULL;
    if (leaf && asprintf(&path, "%.*s/%s", (int)(leaf - image), image, name) < 0)
        return NULL;
    return path;
}

static FILE *activation_file(const char *image, const char *name, const char *mode) {
    char *path = activation_path(image, name);
    FILE *file = path ? fopen(path, mode) : NULL;
    free(path);
    return file;
}

static int activation_retry(const char *image) {
    char *path = activation_path(image, "retry");
    int retry = path && unlink(path) == 0;
    free(path);
    return retry;
}

static int capture_first_render(const char *image, const char *tree, int length) {
    char *path = NULL;
    if (asprintf(&path, "%.*s/.mir-dispatch/result.json", length, tree) < 0) return 0;
    FILE *render = fopen(path, "rb");
    free(path);
    if (!render) return 1;
    char bytes[65536];
    size_t size = fread(bytes, 1, sizeof(bytes), render);
    if (!size || size == sizeof(bytes) || ferror(render) || fclose(render)) return 0;
    FILE *saved = activation_file(image, "first-render.json", "wb");
    return saved && fwrite(bytes, 1, size, saved) == size && fclose(saved) == 0;
}
#endif

int main(int argc, char **argv) {
#ifdef ACTIVATION_FIXTURE
    FILE *marker = activation_file(argv[0], "launches", "a");
    if (!marker || fputs(argc == 1 ? "verify\n" : "provider\n", marker) < 0 ||
        fclose(marker)) return 97;
    if (argc == 1) return 0;
#endif
    if (argc == 1) return run_verifier(argv[0]);
    if (argc == 3 && (!strcmp(argv[1], "verifier-umask") ||
                      !strcmp(argv[1], "verifier-unreadable") ||
                      !strcmp(argv[1], "verifier-descriptor"))) {
        if (!strcmp(argv[1], "verifier-umask")) umask(0200);
        else if (!strcmp(argv[1], "verifier-unreadable")) umask(0400);
        else if (open("/dev/null", O_RDONLY) < 3) return 93;
        if (setenv("VERIFIER_TEST_MODE", argv[1], 1)) return 93;
        execl(argv[2], argv[2], "--ignored", "--exact",
              "executor_verifier::account_verifier_tests::account_verifier_scratch_child",
              (char *)NULL);
        return 93;
    }
    if (argc != 2 || strcmp(argv[1], "app-server")) return 99;
    const char *tmp = getenv("TMPDIR");
    char *cwd = getcwd(NULL, 0);
    if (!tmp || !cwd || chdir(tmp)) return 98;
    const char *mode = getenv("TRANSPORT_TEST_MODE");
    if (mode && (!strcmp(mode, "immediate") || !strcmp(mode, "signalled-held"))) {
        if (!strcmp(mode, "signalled-held")) {
            FILE *wire = fopen("provider-wire", "w");
            if (!wire) return 97;
            fclose(wire);
            if (hold_pipes() < 0) return 95;
        }
        puts("{\"id\":1,\"result\":{\"frame\":\"FINAL\"}}");
        fflush(stdout);
        if (!strcmp(mode, "signalled-held")) raise(SIGTERM);
        return 42;
    }
    if ((mode && !strcmp(mode, "uncertain")) || access("count-spawns", F_OK) == 0) {
        FILE *spawns = fopen("transport-spawns", "a");
        if (!spawns) return 97;
        fputs("spawn\n", spawns);
        fclose(spawns);
    }
    FILE *env = fopen("provider-env", "w"), *wire = fopen("provider-wire", "w");
    if (!env || !wire) return 97;
    fprintf(env, "%s\n", cwd);
    free(cwd);
    for (char **entry = environ; *entry; ++entry) fprintf(env, "%s\n", *entry);
    fclose(env);
    char *line = NULL;
    size_t capacity = 0;
    while (getline(&line, &capacity, stdin) != -1) {
        fputs(line, wire);
        fflush(wire);
        if (strstr(line, "\"method\":\"initialize\"") && access("initialize-error", F_OK) == 0) {
            puts("{\"id\":1,\"error\":{\"code\":-32000,\"message\":\"sample initialize failure\"}}");
            fflush(stdout);
            break;
        }
        if (strstr(line, "\"method\":\"initialize\""))
            puts("{\"id\":1,\"result\":{\"userAgent\":\"sample-provider/1\"}}");
        if (strstr(line, "\"method\":\"thread/start\""))
            puts("{\"id\":2,\"result\":{\"thread\":{\"id\":\"sample-thread\"}}}");
        if (strstr(line, "\"method\":\"turn/start\"")) {
#ifdef ACTIVATION_FIXTURE
            if (!strstr(line, "Review the completed delegated change") &&
                activation_retry(argv[0])) {
                puts("{\"id\":3,\"error\":{\"code\":-32000,\"message\":\"sample RPC failure\"}}");
                fflush(stdout);
                break;
            }
#endif
            if (access("rpc-fail", F_OK) == 0 || unlink("rpc-fail-once") == 0) {
                fputs("stand-in stderr diagnostic\n", stderr);
                puts("{\"method\":\"sample/progress\",\"params\":{}}");
                puts("{\"id\":3,\"error\":{\"code\":-32000,\"message\":\"sample RPC failure\"}}");
                fflush(stdout);
                break;
            }
            if (mode && !strcmp(mode, "timeout")) {
                sleep(5);
                return 0;
            }
            if (mode && !strcmp(mode, "descendant")) {
                pid_t descendant = hold_pipes();
                if (descendant < 0) return 95;
                fprintf(stderr, "%d %d\n", descendant, getpgrp());
                fflush(stderr);
            }
            puts("{\"id\":3,\"result\":{\"turn\":{\"id\":\"sample-turn\"}}}");
            if (strstr(line, "Review the completed delegated change")) {
                if (access("review-timeout", F_OK) == 0) {
                    fflush(stdout);
                    sleep(5);
                    return 0;
                }
                if (access("review-negative", F_OK) == 0)
                    puts("{\"method\":\"turn/completed\",\"params\":{\"threadId\":\"sample-thread\",\"turn\":{\"id\":\"sample-turn\",\"status\":\"completed\",\"items\":[{\"id\":\"sample-item\",\"type\":\"agentMessage\",\"text\":\"{\\\"verdict\\\":\\\"fail\\\",\\\"reason\\\":\\\"fixture-rejected\\\",\\\"findings\\\":[]}\"}]}}}");
                else
                    puts("{\"method\":\"turn/completed\",\"params\":{\"threadId\":\"sample-thread\",\"turn\":{\"id\":\"sample-turn\",\"status\":\"completed\",\"items\":[{\"id\":\"sample-item\",\"type\":\"agentMessage\",\"text\":\"{\\\"verdict\\\":\\\"pass\\\",\\\"reason\\\":\\\"approved\\\",\\\"findings\\\":[]}\"}]}}}");
            } else {
#ifndef ACTIVATION_FIXTURE
                if (access("native-dispatch-edit", F_OK) == 0) {
#else
                {
#endif
                    const char *events = getenv("CODEX_EVENTS_FILE");
                    const char *suffix = events ? strstr(events, "/.mir-dispatch/events.jsonl") : NULL;
#ifdef ACTIVATION_FIXTURE
                    if (suffix && !capture_first_render(argv[0], events, (int)(suffix - events))) return 97;
#endif
                    char *path = NULL;
                    if (suffix) {
                        if (asprintf(&path, "%.*s/nested/text", (int)(suffix - events), events) < 0) return 97;
                        FILE *edit = fopen(path, "w");
                        free(path);
                        if (!edit || fputs("fixture edit\n", edit) < 0 || fclose(edit)) return 97;
                    }
#ifndef ACTIVATION_FIXTURE
                    else return 97;
#endif
                }
                if (access("dispatch-edit", F_OK) == 0) {
                    FILE *edit = fopen("../../nested/text", "w");
                    if (!edit || fputs("fixture edit\n", edit) < 0 || fclose(edit)) return 97;
                }
                if (access("dispatch-progress-fail", F_OK) == 0 &&
                    link("../../nested/text", "../events.jsonl")) return 97;
                if (access("dispatch-progress", F_OK) == 0)
                    puts("{\"method\":\"sample/progress\",\"params\":{}}");
                if (access("dispatch-long-progress", F_OK) == 0)
                    for (int i = 0; i < 12000; i++)
                        puts("{\"method\":\"sample/progress\",\"params\":{}}");
                if (access("dispatch-usage", F_OK) == 0)
                    puts("{\"method\":\"thread/tokenUsage/updated\",\"params\":{\"threadId\":\"sample-thread\",\"tokenUsage\":{\"inputTokens\":3,\"outputTokens\":4}}}");
                if (access("worker-brief-in-place", F_OK) == 0) {
                    FILE *brief = fopen("../brief.md", "w");
                    if (!brief || fputs("fixture brief\n", brief) < 0 || fclose(brief)) return 97;
                }
                if (access("brief-replacement", F_OK) == 0 &&
                    rename("brief-replacement", "../brief.md")) return 97;
                if (access("worker-result", F_OK) == 0) {
                    FILE *result = fopen("../result.json", "w");
                    if (!result || fputs("{\"fixture\":true}\n", result) < 0 || fclose(result)) return 97;
                }
                if (access("worker-positive-review", F_OK) == 0) {
                    FILE *review = fopen("../reviewer.json", "w");
                    if (!review) return 97;
                    fputs("{\"passed\":true,\"reason\":\"worker-canary\","
                          "\"content\":\"\",\"provider\":\"worker\"}\n", review);
                    if (fchmod(fileno(review), 0400) || fclose(review)) return 97;
                }
                if (access("dispatch-usage", F_OK) == 0)
                    puts("{\"method\":\"turn/completed\",\"params\":{\"threadId\":\"sample-thread\",\"turn\":{\"id\":\"sample-turn\",\"status\":\"completed\",\"model\":\"reported-fixture\",\"items\":[{\"id\":\"sample-item\",\"type\":\"agentMessage\",\"text\":\"sample output\"}]}}}");
                else
                    puts("{\"method\":\"turn/completed\",\"params\":{\"threadId\":\"sample-thread\",\"turn\":{\"id\":\"sample-turn\",\"status\":\"completed\",\"items\":[{\"id\":\"sample-item\",\"type\":\"agentMessage\",\"text\":\"sample output\"}]}}}");
            }
        }
        fflush(stdout);
        if (mode && !strcmp(mode, "final-stderr") &&
            strstr(line, "\"method\":\"turn/start\"")) {
            alarm(5);
            while (access("release-stderr", F_OK) != 0) usleep(1000);
            if (hold_pipes() < 0) return 95;
            fputs("last diagnostic", stderr);
            fflush(stderr);
            FILE *ready = fopen("stderr-ready", "w");
            if (!ready) return 97;
            fclose(ready);
            break;
        }
        if (mode && !strcmp(mode, "descendant") &&
            strstr(line, "\"method\":\"turn/start\"")) break;
    }
    free(line);
    fclose(wire);
    return 0;
}
