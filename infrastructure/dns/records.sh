#!/bin/bash
# Development with two mail servers: writes the DNS that they see, as if every
# customer had published what the platform asks for. Reads the platform database.
set -euo pipefail

# Lines of a zone file. TXT values are split, because one string holds 255.
query() {
  psql -v ON_ERROR_STOP=1 -v zone="$MAIL_ZONE" -qtA <<'SQL'
BEGIN READ ONLY;
SELECT set_config('app.scope', 'system', true) \g /dev/null
WITH records (name, line) AS (
    SELECT r.name, CASE
        WHEN r.purpose = 'mx' THEN 'MX ' || rtrim(r.value, '.') || '.'
        ELSE 'TXT ' || (SELECT string_agg('"' || part[1] || '"', ' ')
                        FROM regexp_matches(replace(r.value, '"', '\"'), '.{1,250}', 'g') part)
        END
    FROM mail.domain_dns_records r JOIN mail.domains d ON d.id = r.domain_id
    WHERE d.status = 'active' AND r.purpose <> 'ownership'
    UNION ALL
    SELECT d.mail_code || '.' || :'zone', 'A ' || host(n.ipv4)
    FROM mail.domains d JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
    WHERE d.status IN ('active', 'deleting') AND n.ipv4 IS NOT NULL
    UNION ALL
    SELECT '_spf.' || :'zone',
        'TXT "v=spf1 ' || string_agg('ip4:' || host(ipv4), ' ' ORDER BY name) || ' -all"'
    FROM infrastructure.mail_nodes WHERE ipv4 IS NOT NULL AND status <> 'removed'
    HAVING count(*) > 0
)
SELECT rtrim(name, '.') || '. IN ' || line FROM records ORDER BY 1;
COMMIT;
SQL
}

fixed() { # FIXED_NAMES: name=address, separated by spaces
  local pair
  for pair in $FIXED_NAMES; do
    echo "${pair%%=*}. IN A ${pair#*=}"
    echo "${pair%%=*}. IN TXT \"v=spf1 a -all\""
  done
  # Two senders of scripts/test-nodes.py from outside. Only the first may send from
  # the addresses that Compose does not use.
  echo "outside.test. IN TXT \"v=spf1 ip4:$OUTSIDE -all\""
  echo "bank.test. IN TXT \"v=spf1 ip4:192.0.2.1 -all\""
  echo '_dmarc.outside.test. IN TXT "v=DMARC1; p=reject"'
  echo '_dmarc.bank.test. IN TXT "v=DMARC1; p=reject"'
}

previous=none serial="$(date +%s)"
while sleep 1; do
  # Without the database everybody keeps the names from before. Otherwise mail from one
  # server to the other would go outside. At first only the servers have names.
  if customers="$(query 2>/dev/null)"; then
    records="$(fixed; echo "$customers")"
  elif [[ -s /zone/all ]]; then
    continue
  else
    records="$(fixed)"
  fi
  [[ "$records" != "$previous" ]] || continue
  serial=$((serial + 1)) previous="$records"
  {
    echo '$TTL 2'
    echo "@ IN SOA ns.invalid. nobody.invalid. $serial 60 60 60 2"
    echo "@ IN NS ns.invalid."
    echo "$records"
  } > /zone/new
  mv /zone/new /zone/all
done
