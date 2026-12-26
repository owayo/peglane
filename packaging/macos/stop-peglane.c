// Match the executable image even when the CLI was launched via a symlink.
#include <errno.h>
#include <libproc.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

int main(int argc, char **argv) {
    if (argc != 2) return 1;
    if (geteuid() == 0) {
        // The PKG runs as root. Drop privileges before inspecting or signaling
        // processes. A local make install already runs as the installing user.
        struct stat console;
        if (stat("/dev/console", &console) || console.st_uid < 501 ||
            setuid(console.st_uid) || geteuid() != console.st_uid) {
            fputs("Could not switch to the logged-in user.\n", stderr);
            return 1;
        }
    }

    char directory[PROC_PIDPATHINFO_MAXSIZE];
    if (!realpath(argv[1], directory) || strcmp(directory, argv[1])) {
        fputs("Expected a physical Peglane executable directory.\n", stderr);
        return 1;
    }
    const size_t length = strlen(directory);
    static pid_t pids[65536];
    for (int attempt = 0; attempt <= 50; ++attempt) {
        int bytes = proc_listpids(PROC_UID_ONLY, geteuid(), pids, sizeof(pids));
        if (bytes <= 0 || (size_t)bytes >= sizeof(pids)) {
            fputs("Could not list Peglane processes.\n", stderr);
            return 1;
        }
        int running = 0;
        for (size_t i = 0; i < (size_t)bytes / sizeof(pid_t); ++i) {
            pid_t pid = pids[i];
            char image[PROC_PIDPATHINFO_MAXSIZE];
            if (pid <= 1 || proc_pidpath(pid, image, sizeof(image)) <= 0) continue;
            if (strncmp(image, directory, length) != 0) continue;
            if (strcmp(image + length, "/peglane") &&
                strcmp(image + length, "/peglane-desktop")) continue;
            running = 1;
            if (attempt == 50) break;
            if (kill(pid, attempt < 10 ? SIGTERM : SIGKILL) && errno != ESRCH) {
                perror("Could not stop Peglane");
                return 1;
            }
        }
        if (!running) return 0;
        usleep(100000);
    }
    fputs("Peglane is still running. Stop any clients that keep restarting it.\n", stderr);
    return 1;
}
