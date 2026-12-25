/**
 * The alarms of `infrastructure/monitoring/rules` in a few words, for the filter.
 * The test of this portal compares both.
 */
export const ALARMS: readonly (readonly [group: string, names: Readonly<Record<string, string>>])[] = [
  ["Mail servers", {
    MailServerDown: "Mail server down",
    MailDatabaseDown: "Database of a mail server down",
    MailServerNotMeasured: "Mail server without figures",
    PasswordHashesVisible: "Password hashes visible",
    MailQueueGrowing: "Many waiting messages",
    MailboxMissing: "Mailboxes missing",
    CertificateEnds: "Certificate ends",
    MailStorageFilling: "Storage for mail nearly full",
    DiskFilling: "Disk nearly full",
    MoveStuck: "Move does not end",
    MovesHeld: "Moves wait after a restore",
  }],
  ["Abuse", {
    AddressOnBlocklist: "Mail server on a blocklist",
    CustomerBlocked: "Customers stopped from sending",
    MailboxBlocked: "Mailboxes stopped from sending",
    ComplaintAboutMail: "Complaints about our mail",
    MailEventsMissing: "No reports from a mail server",
  }],
  ["Backups", {
    RecoveryNotFinished: "Restore not finished",
    BackupMissing: "No good backup",
    BackupLogLate: "Newest changes not in the storage",
    BackupLogPilesUp: "Changes pile up on the disk",
    BackupLogGap: "Gap in the log of changes",
    BackupTestRestoreFailed: "Test restore failed",
    BackupTestRestoreMissing: "No test restore",
    BackupStorageFillsUp: "Backup storage nearly full",
  }],
  ["Platform", {
    ApiDown: "API down",
    MonitoringWorkerDown: "Monitoring worker down",
    ProcessDown: "Process down",
    PortalsUnreachable: "Portals and webmail not reached",
    PortalCertificate: "Wrong certificate of the portals",
    DatabaseDown: "Database of the platform down",
    RedisDown: "Redis down",
    ComponentUnreachable: "Part of the platform not reached",
    DatabaseLogGrowing: "Log of a database grows",
    ClockJumped: "Clock jumped",
    JobFails: "Job fails",
    JobLate: "Job does not run",
    WorkKeepsFailing: "Work keeps failing",
    EmailsFailing: "Emails do not leave",
    EmailProviderRefuses: "Email provider refuses us",
  }],
  ["Payments", {
    WalletBooksDiffer: "Balance of a wallet is wrong",
    PaymentKeyRefused: "Razorpay refuses our key",
    PaymentNotificationGivenUp: "Payment notifications not processed",
  }],
  ["Monitoring itself", {
    MeasuringFails: "Something is not measured",
    ConditionsUnreadable: "State cannot be read",
    AlarmsNotDelivered: "Alarms cannot be sent",
    RulesFail: "Rule cannot be checked",
  }],
];
