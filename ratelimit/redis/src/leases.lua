-- One trusted primary. Validate the whole group before changing any key.
local action, member, duration = ARGV[1], ARGV[2], tonumber(ARGV[3])
local clock = redis.call('TIME')
local now = clock[1] * 1000 + math.floor(clock[2] / 1000)
local denied = false
for i, key in ipairs(KEYS) do
  local score = redis.call('ZSCORE', key, member)
  local live = score and tonumber(score) > now
  if action == 'join' then
    local count = redis.call('ZCOUNT', key, '(' .. now, '+inf')
    if live or count >= tonumber(ARGV[i + 3]) then denied = true end
  elseif action == 'renew' then
    if not live then denied = true end
  elseif action ~= 'leave' then
    return redis.error_reply('unknown lease action')
  end
end
if denied then return 0 end
for _, key in ipairs(KEYS) do
  if action == 'leave' then
    redis.call('ZREM', key, member)
  else
    redis.call('ZREMRANGEBYSCORE', key, '-inf', now)
    redis.call('ZADD', key, now + duration, member)
    if redis.call('PTTL', key) < duration * 2 then
      redis.call('PEXPIRE', key, duration * 2)
    end
  end
end
return 1
