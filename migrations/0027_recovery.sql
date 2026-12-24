-- The backup containers sign in only to report. Every function is open to everybody until
-- somebody says otherwise, so they could also ask whether a restore waits.
REVOKE EXECUTE ON FUNCTION infrastructure.recovery_needed, infrastructure.own_timeline,
    infrastructure.own_restore_id FROM PUBLIC;
GRANT EXECUTE ON FUNCTION infrastructure.recovery_needed, infrastructure.own_timeline,
    infrastructure.own_restore_id TO platform_app;
