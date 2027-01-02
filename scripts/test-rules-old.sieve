# ResellerMail rules 3
require ["variables", "envelope", "reject", "vnd.stalwart.expressions"];
reject "451 4.3.0 The sender could not be checked. Please try again in a few minutes.";
let "login" "to_lowercase(env.authenticated_as)";
let "me" "account_id(login)";
let "sent_as" "to_lowercase(envelope.from)";
let "through" "account_id(sent_as)";
let "addr" "to_lowercase(header.from.addr)";
let "from" "account_id(addr)";
let "wild" "account_id('nobody.7f3a9c1e5b@' + email_part(addr, 'domain'))";
let "known" "is_number(me) && me >= 0 && is_number(from) && is_number(wild) && is_number(through)";
let "right" "count(header.from[*].addr[*]) == 1 && (addr == sent_as || addr == login || (from == me && wild != me))";
let "sender_count" "count(header.sender[*].addr[*])";
if eval "sender_count > 0" {
    let "x" "to_lowercase(header.sender.addr)";
    let "x_owner" "account_id(x)";
    let "x_wild" "account_id('nobody.7f3a9c1e5b@' + email_part(x, 'domain'))";
    let "known" "known && is_number(x_owner) && is_number(x_wild)";
    let "right" "right && sender_count == 1 && (x == sent_as || x == login || (x_owner == me && x_wild != me))";
}
let "again_count" "count(header.resent-from[*].addr[*])";
if eval "again_count > 0" {
    let "x" "to_lowercase(header.resent-from.addr)";
    let "x_owner" "account_id(x)";
    let "x_wild" "account_id('nobody.7f3a9c1e5b@' + email_part(x, 'domain'))";
    let "known" "known && is_number(x_owner) && is_number(x_wild)";
    let "right" "right && again_count == 1 && (x == sent_as || x == login || (x_owner == me && x_wild != me))";
}
let "others_count" "count(header.resent-sender[*].addr[*])";
if eval "others_count > 0" {
    let "x" "to_lowercase(header.resent-sender.addr)";
    let "x_owner" "account_id(x)";
    let "x_wild" "account_id('nobody.7f3a9c1e5b@' + email_part(x, 'domain'))";
    let "known" "known && is_number(x_owner) && is_number(x_wild)";
    let "right" "right && others_count == 1 && (x == sent_as || x == login || (x_owner == me && x_wild != me))";
}
if eval "known" {
    if eval "key_exists('quiet-domains', email_part(addr, 'domain')) || key_exists('quiet-domains', email_part(sent_as, 'domain'))" {
        reject "550 5.7.1 Mail from this domain cannot be sent yet. First its DNS records have to be set, as the customer portal shows them.";
    } elsif eval "right && from >= 0 && has_permission(from, 'emailSend') && has_permission(through, 'emailSend')" {
        keep;
    } elsif eval "sender_count == 0 && count(header.from[*].addr[*]) == 1 && count(envelope.to) == 1 && account_id(envelope.to) == me && header.from.addr == 'calendar-notification@' + email_part(env.authenticated_as, 'domain')" {
        keep;
    } else {
        reject "550 5.7.1 The sender must be the address of your mailbox or one of its aliases. Please correct it in your mail program.";
    }
}
