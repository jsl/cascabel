-- One snapshot of server time for the entire decision. Check every key
-- before charging any bucket. ARGV alternates burst and refill milliseconds.
local clock = redis.call("TIME")
local now = 1000 * tonumber(clock[1]) + math.floor(tonumber(clock[2]) / 1000)
local balances = {}
local exhausted = false
for i, key in ipairs(KEYS) do
    local burst = tonumber(ARGV[2*i-1])
    local period = tonumber(ARGV[2*i])
    local balance = burst
    if redis.call("EXISTS", key) == 1 then
        local row = redis.call("HMGET", key, "capacity", "refill_ms", "tokens", "last_ms")
        local tokens = tonumber(row[3])
        local last = tonumber(row[4])
        if tonumber(row[1]) ~= burst or tonumber(row[2]) ~= period
            or not tokens or not (tokens >= 0 and tokens <= burst)
            or not last or not (last >= 0 and last < 9007199254740992 and last == math.floor(last)) then
            return redis.error_reply("incompatible bucket")
        end
        balance = math.min(burst, tokens + math.max(0, now - last) / period)
    end
    if balance < 1 then exhausted = true end
    balances[i] = balance
end
if exhausted then return 0 end
for i, key in ipairs(KEYS) do
    local burst = tonumber(ARGV[2*i-1])
    local period = tonumber(ARGV[2*i])
    redis.call("HSET", key, "capacity", burst, "refill_ms", period,
               "tokens", balances[i] - 1, "last_ms", now)
    redis.call("PEXPIRE", key, math.max(1000, 2 * burst * period))
end
return 1
