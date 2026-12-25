import type { BackupKind, BackupServer } from "@resellermail/portal/lib/api-types";
import { dateTime, number, words } from "@resellermail/portal/lib/format";

export const KINDS: Record<BackupKind, string> = {
  full: "Full backup",
  differential: "Backup of the changes",
  log_check: "Check of the log",
  test_restore: "Test restore",
  files: "Copy of the files",
};

/** Why a job failed. The words come from `infrastructure/backup/scripts`. */
const ERRORS: Record<string, string> = {
  storage: "The storage does not answer, refuses the key, or takes nothing more.",
  database: "The database did not answer.",
  wrong_passphrase: "The passphrase does not open the backups in the storage.",
  other_database: "Under this name, the storage has backups of another database.",
  log_not_archived: "The newest changes did not reach the storage in time.",
  backup_failed: "The backup stopped. The log of its backup container says why.",
  damaged_pages: "The database has damaged pages, so the backup has them too. Look at its disk.",
  no_backup: "The storage has no good backup.",
  gap: "A piece of the log of changes is missing, so not every moment can be brought back. A new full backup starts by itself.",
  damaged_log:
    "A file of the log of changes is damaged in the storage, so what came after it cannot be brought back. A new full backup starts by itself. The log of its backup container names the file. Put back its version from before the damage soon: the storage keeps older ones for some days only.",
  no_space: "The disk has no room to try it.",
  restore_failed: "The backup could not be read back.",
  replay_failed: "The changes after the backup could not be repeated.",
  check_failed: "The restored copy could not be looked at.",
  not_the_same: "The restored copy has less in it than the database. The backup may be useless.",
  damaged: "The restored copy is damaged. The backup may be useless.",
  no_files: "There was nothing to copy. Check which folders the container sees.",
  encryption: "The files could not be packed and encrypted.",
  old_list:
    "The files were copied, but the list of erased customers is older than a day. After a restore, nobody would know who was erased since. The log of the container backup-files-reports says why.",
};
export const errorSentence = (error: string | null | undefined) =>
  error ? (ERRORS[error] ?? `${words(error)}. The log of its backup container says more.`) : "The log of its backup container says why.";

export const FILES = "files";
/** The name of a server as people say it. */
export const nameOf = (server: string) =>
  server === "platform" ? "Database of the platform" : server === FILES ? "Settings, certificates and webmail" : `Mail server ${server}`;

const HOUR = 3_600_000;
export type Problem = { bad: boolean; text: string };

/** What is wrong with the backups of one server, the worst first. The limits are those of the alarms. */
export function problemsOf(server: BackupServer, now = Date.now()): Problem[] {
  const files = server.server === FILES;
  const age = (time: string) => now - Date.parse(time);
  const last = server.last_backup_at;
  const tested = server.last_jobs.find(({ kind }) => kind === "test_restore");
  const silent = !files && server.reported_at && age(server.reported_at) > HOUR / 4;
  const problems: (Problem | false | null | undefined | "")[] = [
    server.recovery_needed && { bad: true, text: "This database went back in time, and the work after it is not finished." },
    !last && {
      bad: true,
      text: files
        ? "There is no copy. Without the settings and keys in it, not even the backups of the databases can be opened on a new machine."
        : "There is no backup. If this disk breaks, everything on it is lost.",
    },
    last && age(last) > 26 * HOUR && { bad: true, text: "The last good backup is more than 26 hours old." },
    silent && { bad: true, text: `Its backup container has reported nothing since ${dateTime(server.reported_at ?? "")}. Check whether it runs.` },
    !silent && last && server.log_archived_until && age(server.log_archived_until) > HOUR / 4 && {
      bad: true,
      text: `Changes since ${dateTime(server.log_archived_until)} are not in the storage. If this disk breaks, they are lost.`,
    },
    (server.log_files_waiting ?? 0) > 128 && {
      bad: true,
      text: `${number(server.log_files_waiting ?? 0)} log files wait for the storage and fill the disk. Bring the storage back or make room. Never delete files of the database.`,
    },
    ...server.last_jobs.map(({ kind, result, error, finished_at }) =>
      result === "failed" && {
        // Another kind of backup may have worked since.
        old: ["full", "differential", "files"].includes(kind) && !!last && Date.parse(finished_at) < Date.parse(last),
        bad: true,
        text: `${KINDS[kind]} failed on ${dateTime(finished_at)}. ${errorSentence(error)}`,
      }).filter((problem) => problem && !problem.old),
    last && !files && !tested && { bad: false, text: "Nobody has tried yet whether this backup can be brought back. The weekly test restore does it by itself." },
    tested?.result === "ok" && age(tested.finished_at) > 8 * 24 * HOUR && {
      bad: false,
      text: "The last test restore is more than 8 days old. It should run every week.",
    },
  ];
  return problems.filter((problem) => !!problem).sort((a, b) => Number(b.bad) - Number(a.bad));
}
