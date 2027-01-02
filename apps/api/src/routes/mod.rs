//! Handlers. Each is registered through its OpenAPI description, so an
//! endpoint that is missing from the contract cannot exist.

mod abuse;
mod account;
mod aliases;
mod api_keys;
mod audit;
mod auth;
mod backups;
mod billing_profiles;
mod brands;
mod credit_notes;
mod customers;
mod domains;
mod files;
mod first_administrator;
mod forwarders;
mod given_plans;
mod imports;
mod invoices;
mod lists;
mod mail_log;
mod mail_moves;
mod mail_names;
mod mail_nodes;
mod mail_rules;
mod mailbox_links;
mod mailbox_security;
mod mailboxes;
mod mailboxes_bulk;
mod monitoring;
mod payments;
mod phones;
mod plans;
mod portal_rules;
mod prices;
mod resellers;
mod selling_webhook;
mod sign_in_countries;
mod subscriptions;
mod summary;
mod support;
mod tax_settings;
mod totals;
mod usage;
mod users;
mod wallets;
mod webhooks;

use utoipa_axum::{router::OpenApiRouter, routes};

use crate::app::AppState;

/// In parts: without optimisation each route keeps its place on the stack until the end of
/// the function, and all in one needed half of what a thread has.
pub fn router() -> OpenApiRouter<AppState> {
    people()
        .merge(tenants())
        .merge(mail())
        .merge(mailbox_links())
        .merge(others())
}

fn people() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(auth::login))
        .routes(routes!(auth::verify_mfa))
        .routes(routes!(auth::refresh))
        .routes(routes!(auth::logout))
        .routes(routes!(auth::forgot_password))
        .routes(routes!(auth::reset_password))
        .routes(routes!(auth::accept_invitation))
        .routes(routes!(auth::confirm_email))
        .routes(routes!(account::me, account::rename))
        .routes(routes!(account::change_email))
        .routes(routes!(account::tenant, account::change_tenant))
        .routes(routes!(account::sessions, account::end_sessions))
        .routes(routes!(account::end_session))
        .routes(routes!(account::login_history))
        .routes(routes!(account::change_password))
        .routes(routes!(account::send_mfa_setup_code))
        .routes(routes!(account::begin_mfa_setup))
        .routes(routes!(account::confirm_mfa_setup))
        .routes(routes!(account::disable_mfa))
        .routes(routes!(account::new_recovery_codes))
        .routes(routes!(users::list, users::invite))
        .routes(routes!(users::get, users::rename, users::cancel_invitation))
        .routes(routes!(users::permissions, users::set_permissions))
        .routes(routes!(users::roles))
        .routes(routes!(summary::get))
        .routes(routes!(summary::search))
        .routes(routes!(users::set_role))
        .routes(routes!(users::block))
        .routes(routes!(users::restore))
        .routes(routes!(users::invite_again))
        .routes(routes!(users::reset_mfa))
        .routes(routes!(users::end_sessions))
}

fn tenants() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(resellers::list, resellers::create))
        .routes(routes!(resellers::get, resellers::change))
        .routes(routes!(resellers::suspend))
        .routes(routes!(resellers::restore))
        .routes(routes!(resellers::close))
        .routes(routes!(totals::get, totals::set, totals::end))
        .routes(routes!(totals::shares))
        .routes(routes!(customers::list, customers::create))
        .routes(routes!(customers::get, customers::change))
        .routes(routes!(customers::suspend))
        .routes(routes!(customers::restore))
        .routes(routes!(customers::close))
        .routes(routes!(customers::erase))
        .routes(routes!(customers::move_to))
        .routes(routes!(first_administrator::of_customer))
        .routes(routes!(first_administrator::of_reseller))
        .routes(routes!(
            given_plans::get,
            given_plans::put,
            given_plans::end
        ))
        .routes(routes!(
            given_plans::block_customer,
            given_plans::free_customer
        ))
        .routes(routes!(
            given_plans::block_reseller,
            given_plans::free_reseller
        ))
        .routes(routes!(totals::set_share, totals::end_share))
}

fn mail() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(domains::list, domains::add))
        .routes(routes!(domains::get, domains::delete))
        .routes(routes!(domains::check))
        .routes(routes!(domains::suspend))
        .routes(routes!(domains::restore))
        .routes(routes!(domains::choose_mail_node))
        .routes(routes!(domains::set_main, domains::end_main))
        .routes(routes!(domains::set_catch_all, domains::end_catch_all))
        .routes(routes!(domains::cloudflare_preview))
        .routes(routes!(domains::cloudflare_apply))
        .routes(routes!(mailboxes::list, mailboxes::create))
        .routes(routes!(mailboxes::import))
        .routes(routes!(mailboxes_bulk::bulk))
        .routes(routes!(mailboxes::import_state))
        .routes(routes!(
            mailboxes::get,
            mailboxes::change,
            mailboxes::delete
        ))
        .routes(routes!(mailboxes::connection))
        .routes(routes!(mailboxes::set_aliases))
        .routes(routes!(mailboxes::rename))
        .routes(routes!(mailboxes::hand_over, mailboxes::undo_hand_over))
        .routes(routes!(mailboxes::reset_password))
        .routes(routes!(
            mailboxes::app_passwords,
            mailboxes::revoke_app_passwords
        ))
        .routes(routes!(mailboxes::members, mailboxes::set_members))
        .routes(routes!(mailboxes::memberships))
        .routes(routes!(
            mailboxes::absence,
            mailboxes::set_absence,
            mailboxes::end_absence
        ))
        .routes(routes!(mailboxes::suspend))
        .routes(routes!(mailboxes::restore))
        .routes(routes!(aliases::list))
        .routes(routes!(forwarders::list, forwarders::create))
        .routes(routes!(
            forwarders::get,
            forwarders::change,
            forwarders::delete
        ))
        .routes(routes!(lists::list, lists::create))
        .routes(routes!(lists::get, lists::change, lists::delete))
        .routes(routes!(lists::members, lists::set_members))
}

fn mailbox_links() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(
            mailbox_links::invite,
            mailbox_links::cancel_invitation
        ))
        .routes(routes!(mailbox_links::remove_recovery))
        .routes(routes!(
            mailbox_links::password_help,
            mailbox_links::set_password_help
        ))
        .routes(routes!(sign_in_countries::preview))
        .routes(routes!(
            sign_in_countries::warnings,
            sign_in_countries::set_warnings
        ))
        .routes(routes!(mailbox_links::open_password))
        .routes(routes!(mailbox_links::set_password))
        .routes(routes!(mailbox_links::forgot_password))
        .routes(routes!(mailbox_links::check_code))
        .routes(routes!(mailbox_links::request_address))
        .routes(routes!(mailbox_links::open_address))
        .routes(routes!(mailbox_links::name_address))
        .routes(routes!(mailbox_links::confirm_address))
        .routes(routes!(mailbox_links::undo_address))
        .merge(mailbox_security())
}

fn mailbox_security() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(
            mailbox_security::rules,
            mailbox_security::set_rules
        ))
        .routes(routes!(mailbox_security::link))
        .routes(routes!(mailbox_security::state))
        .routes(routes!(mailbox_security::look_at_link))
        .routes(routes!(mailbox_security::open))
        .routes(routes!(mailbox_security::close))
        .routes(routes!(mailbox_security::send_link))
        .routes(routes!(mailbox_security::begin))
        .routes(routes!(mailbox_security::confirm))
        .routes(routes!(mailbox_security::remove))
        .routes(routes!(mailbox_security::renew_codes))
        .routes(routes!(mailbox_security::password))
        .routes(routes!(
            mailbox_security::create_app_password,
            mailbox_security::remove_all_app_passwords
        ))
        .routes(routes!(mailbox_security::remove_app_password))
        .routes(routes!(phones::rules, phones::set_rules))
        .routes(routes!(phones::phones))
        .routes(routes!(phones::remove))
        .routes(routes!(phones::own))
        .routes(routes!(phones::remove_own))
        .routes(routes!(phones::make_profile))
        .routes(routes!(phones::profile))
}

fn others() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(payments::list))
        .routes(routes!(payments::get))
        .routes(routes!(payments::refund))
        .routes(routes!(payments::requests))
        .routes(routes!(payments::request))
        .merge(abuse::router())
        .merge(files::router())
        .merge(mail_log::router())
        .merge(mail_rules::router())
        .merge(webhooks::router())
        .merge(brands::router())
        .merge(portal_rules::router())
        .merge(selling_webhook::router())
        .merge(imports::router())
        .routes(routes!(plans::list, plans::create))
        .routes(routes!(plans::get, plans::change))
        .routes(routes!(prices::list, prices::set))
        .routes(routes!(prices::end))
        .routes(routes!(subscriptions::list, subscriptions::order))
        .routes(routes!(subscriptions::preview_order))
        .routes(routes!(subscriptions::get))
        .routes(routes!(subscriptions::preview_change))
        .routes(routes!(subscriptions::change))
        .routes(routes!(subscriptions::cancel))
        .routes(routes!(subscriptions::resume))
        .routes(routes!(audit::search))
        .routes(routes!(api_keys::list, api_keys::create))
        .routes(routes!(api_keys::revoke))
        .routes(routes!(backups::servers))
        .routes(routes!(backups::jobs))
        .routes(routes!(mail_names::list))
        .routes(routes!(monitoring::alerts))
        .routes(routes!(monitoring::figures))
        .routes(routes!(mail_nodes::list))
        .routes(routes!(
            mail_nodes::get,
            mail_nodes::change,
            mail_nodes::remove
        ))
        .routes(routes!(mail_nodes::queue))
        .routes(routes!(mail_nodes::retry))
        .routes(routes!(mail_nodes::cancel))
        .routes(routes!(mail_moves::list, mail_moves::plan))
        .routes(routes!(mail_moves::get, mail_moves::change))
        .routes(routes!(mail_moves::cancel))
        .routes(routes!(mail_moves::drain))
        .routes(routes!(wallets::list))
        .routes(routes!(wallets::get))
        .routes(routes!(wallets::entries))
        .routes(routes!(wallets::adjust))
        .routes(routes!(wallets::set_credit_limit))
        .routes(routes!(wallets::top_up))
        .routes(routes!(wallets::top_up_state))
        .routes(routes!(tax_settings::list, tax_settings::add))
        .routes(routes!(billing_profiles::get, billing_profiles::put))
        .routes(routes!(invoices::list))
        .routes(routes!(invoices::get))
        .routes(routes!(invoices::pdf))
        .routes(routes!(invoices::charges))
        .routes(routes!(credit_notes::issue))
        .routes(routes!(support::customers))
        .routes(routes!(support::resellers))
        .routes(routes!(support::list, support::open))
        .routes(routes!(support::end))
        .routes(routes!(usage::list))
        .routes(routes!(usage::total))
        .routes(routes!(usage::export))
        .routes(routes!(usage::customer))
}
