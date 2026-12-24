-- The mail server of each domain, from a file that the usage worker writes. Reading
-- it here needs neither a restart nor a way into this process for somebody else.
local FILE = "/domains/domains"
local EVERY = 2000

local text = nil
local nodes = {}

local function read()
  local file = io.open(FILE, "r")
  -- Without the file, what was known stays.
  if not file then return end
  local new = file:read("a")
  file:close()
  if not new or new == text then return end
  local found, count = {}, 0
  for domain, node in new:gmatch("([^%s]+) ([%w-]+)\n") do
    found[domain] = node
    count = count + 1
  end
  text, nodes = new, found
  core.Info("domains read: " .. count)
end

core.register_init(read)
core.register_task(function()
  while true do
    core.msleep(EVERY)
    read()
  end
end)

-- The name of a backend, or nothing.
core.register_converters("node_of", function(domain)
  return nodes[domain:lower()] or ""
end)

core.register_fetches("domains_read", function()
  return text ~= nil
end)
