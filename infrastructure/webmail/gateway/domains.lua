-- What the usage worker writes, in lines of two words. Reading it here needs neither a
-- restart nor a way into this process for somebody else.
--   domains  a domain and its mail server
--   names    a further address of a mailbox and its main address
--   phones   the main address of a mailbox whose phones may synchronize, and "on"
local FOLDER = "/domains/"
local EVERY = 2000

local lists = { domains = {}, names = {}, phones = {} }
local texts = {}

local function read(name)
  local file = io.open(FOLDER .. name, "r")
  -- Without the file, what was known stays.
  if not file then return end
  local new = file:read("a")
  file:close()
  if not new or new == texts[name] then return end
  local found, count = {}, 0
  for first, second in new:gmatch("([^%s]+) ([^%s]+)\n") do
    found[first] = second
    count = count + 1
  end
  texts[name], lists[name] = new, found
  core.Info(name .. " read: " .. count)
end

local function read_all()
  for name in pairs(lists) do read(name) end
end

core.register_init(read_all)
core.register_task(function()
  while true do
    core.msleep(EVERY)
    read_all()
  end
end)

-- The name of a backend, or nothing.
core.register_converters("node_of", function(domain)
  return lists.domains[domain:lower()] or ""
end)

core.register_fetches("domains_read", function()
  return texts.domains ~= nil
end)

local function main_address(address)
  address = address:lower()
  return lists.names[address] or address
end

-- Whether phones of this person may use ActiveSync now. Phones write a name of a domain before
-- the address, "EXAMPLE\anna@example.com", which the mail server leaves out as well.
core.register_converters("phone_of", function(person)
  return lists.phones[main_address(person:gsub("^.*\\", ""))] ~= nil
end)

-- Whether the password of this sign-in is an app password. The mail server makes "app_" and 36
-- more characters, but takes any other character for the "_", and base64 that is not finished
-- properly. So this reads it itself, and no less than the server does. A word that somebody has
-- chosen, like "apple-tree-7", is none.
local DIGITS = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
core.register_fetches("app_password", function(txn)
  local text = (txn.sf:req_fhdr("authorization") or ""):match("^%S+ ([%w+/]+)")
  if not text then return false end
  local bytes, bits, held = {}, 0, 0
  for digit in text:gmatch(".") do
    bits, held = ((bits << 6) | (DIGITS:find(digit, 1, true) - 1)) & 0xffffff, held + 6
    if held >= 8 then
      held = held - 8
      bytes[#bytes + 1] = string.char((bits >> held) & 0xff)
    end
  end
  return table.concat(bytes):match("^[^:]*:app." .. ("%w"):rep(35)) ~= nil
end)

-- Calendars and contacts (/dav). The mail server answers differently for an address that
-- exists and one that does not, so nobody may ask about the address of somebody else:
--   dav_refused  the request names one where only the own may stand
--   dav_foreign  the calendar or address book of somebody else, perhaps shared with the
--                person. "Not allowed" and "not there" then get the same answer
local KINDS = { cal = true, card = true, pal = true, itip = true }
-- Longer than any list of a phone, and as much as the gateway surely keeps of a body.
local LONGEST = 24576

local function decoded(text)
  return (text:gsub("%%(%x%x)", function(hex) return string.char(tonumber(hex, 16)) end))
end

-- Kind and owner in a path as the mail server reads it, or nothing if it is written in a
-- way that no program needs.
local function parts(path)
  local after = path:match("^/dav(.*)$")
  if not after or path:find("//", 1, true) or path:find("\\", 1, true) or path:find("/.", 1, true)
    or path:lower():find("%2f", 1, true) or path:lower():find("%5c", 1, true) or path:lower():find("%00", 1, true)
    or path:lower():find("/%2e", 1, true) or after:find("/dav/", 1, true) then
    return nil
  end
  local kind, owner = after:match("^/(%w+)/?([^/]*)")
  if not kind then return nil end
  return kind, main_address(decoded(owner))
end

-- An address of a file in a header or a body, with or without the name of the host.
local function owner_in(text)
  local path = text:gsub("^%s+", ""):gsub("%s+$", ""):gsub("^%w+://[^/]*", "")
  local kind, owner = parts(path)
  return kind and owner
end

core.register_action("dav", { "http-req" }, function(txn)
  local function refuse() txn:set_var("txn.dav_refused", true) end
  local person = main_address(txn:get_var("txn.person") or "")
  local method, headers = txn.sf:method(), txn.http:req_get_headers()
  local kind, owner = parts(txn.sf:path())
  if not kind or not KINDS[kind] then return refuse() end
  local foreign = owner ~= "" and owner ~= person
  if foreign and kind ~= "cal" and kind ~= "card" then return refuse() end
  -- Who may see a calendar is set in the webmail. The answer would tell who exists, and so
  -- would the one about free times, which nobody publishes here.
  if method == "ACL" or (method == "POST" and kind == "itip") then return refuse() end

  local function allowed(text)
    local named = owner_in(text)
    return named == person or (foreign and named == owner)
  end
  for _, value in pairs(headers["destination"] or {}) do
    if not allowed(value) then return refuse() end
  end
  for _, value in pairs(headers["if"] or {}) do
    for resource in value:gmatch("<([^>]*)>") do
      if resource:find("/", 1, true) and not allowed(resource) then return refuse() end
    end
  end
  if method == "REPORT" then
    local body = txn.sf:req_body()
    if #body >= LONGEST then return txn:set_var("txn.dav_long", true) end
    if body:find("multiget", 1, true) then
      -- Another way to write a character, or a part that hides from this look.
      if body:find("&#", 1, true) or body:find("<!", 1, true) then return refuse() end
      for value in body:gmatch(">([^<]*)<") do
        if value:find("/", 1, true) and not allowed(value) then return refuse() end
      end
    end
  end
  if foreign then txn:set_var("txn.dav_foreign", true) end
end, 0)
