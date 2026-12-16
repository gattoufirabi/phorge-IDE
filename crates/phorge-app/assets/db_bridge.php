<?php
// Phorge database bridge: reads one JSON request on stdin, answers JSON.
// Request: {"dsn", "user", "password", "action": "query"|"schema"|"ping", "sql", "limit"}
declare(strict_types=1);
error_reporting(E_ALL & ~E_DEPRECATED);

function out(array $data): void
{
    echo json_encode($data, JSON_INVALID_UTF8_SUBSTITUTE | JSON_PARTIAL_OUTPUT_ON_ERROR);
    exit(0);
}

$req = json_decode((string) stream_get_contents(STDIN), true);
if (!is_array($req)) {
    out(['ok' => false, 'error' => 'bad request']);
}
try {
    $pdo = new PDO($req['dsn'], $req['user'] ?? null, $req['password'] ?? null, [
        PDO::ATTR_ERRMODE => PDO::ERRMODE_EXCEPTION,
        PDO::ATTR_TIMEOUT => 10,
    ]);
} catch (Throwable $e) {
    out(['ok' => false, 'error' => 'connect: ' . $e->getMessage(), 'drivers' => PDO::getAvailableDrivers()]);
}
$driver = $pdo->getAttribute(PDO::ATTR_DRIVER_NAME);

function cell(mixed $v): ?string
{
    if ($v === null) {
        return null;
    }
    if (is_resource($v)) {
        $v = stream_get_contents($v);
    }
    $s = (string) $v;
    if (!mb_check_encoding($s, 'UTF-8')) {
        return '0x' . bin2hex(substr($s, 0, 64)) . (strlen($s) > 64 ? '…' : '');
    }
    return mb_strlen($s) > 2000 ? mb_substr($s, 0, 2000) . '…' : $s;
}

try {
    switch ($req['action'] ?? 'query') {
        case 'ping':
            out(['ok' => true, 'driver' => $driver, 'version' => $pdo->getAttribute(PDO::ATTR_SERVER_VERSION)]);
        case 'schema':
            $tables = [];
            if ($driver === 'sqlite') {
                $names = $pdo->query("SELECT name, type FROM sqlite_master WHERE type IN ('table','view') AND name NOT LIKE 'sqlite_%' ORDER BY name")->fetchAll(PDO::FETCH_ASSOC);
                foreach ($names as $t) {
                    $cols = [];
                    foreach ($pdo->query('PRAGMA table_info(' . $pdo->quote($t['name']) . ')') as $c) {
                        $cols[] = ['name' => $c['name'], 'type' => $c['type'], 'nullable' => !$c['notnull'], 'key' => $c['pk'] ? 'PRI' : ''];
                    }
                    $tables[] = ['name' => $t['name'], 'kind' => $t['type'], 'columns' => $cols];
                }
            } else {
                $schema = $driver === 'pgsql' ? "table_schema = current_schema()" : "table_schema = DATABASE()";
                $key = $driver === 'mysql' ? 'column_key' : "''";
                $rows = $pdo->query("SELECT table_name AS t, column_name AS c, data_type AS ty, is_nullable AS n, $key AS k
                    FROM information_schema.columns WHERE $schema ORDER BY table_name, ordinal_position")->fetchAll(PDO::FETCH_ASSOC);
                $by = [];
                foreach ($rows as $r) {
                    $r = array_change_key_case($r, CASE_LOWER);
                    $by[$r['t']][] = ['name' => $r['c'], 'type' => $r['ty'], 'nullable' => $r['n'] === 'YES', 'key' => (string) $r['k']];
                }
                foreach ($by as $name => $cols) {
                    $tables[] = ['name' => $name, 'kind' => 'table', 'columns' => $cols];
                }
            }
            out(['ok' => true, 'tables' => $tables]);
        default:
            $limit = (int) ($req['limit'] ?? 500);
            $start = microtime(true);
            $stmt = $pdo->query($req['sql']);
            $columns = [];
            for ($i = 0; $i < $stmt->columnCount(); $i++) {
                $meta = $stmt->getColumnMeta($i);
                $columns[] = $meta['name'] ?? "col$i";
            }
            $rows = [];
            $more = false;
            if ($columns) {
                while (($r = $stmt->fetch(PDO::FETCH_NUM)) !== false) {
                    if (count($rows) >= $limit) {
                        $more = true;
                        break;
                    }
                    $rows[] = array_map('cell', $r);
                }
            }
            out([
                'ok' => true,
                'columns' => $columns,
                'rows' => $rows,
                'more' => $more,
                'affected' => $columns ? null : $stmt->rowCount(),
                'ms' => round((microtime(true) - $start) * 1000, 1),
            ]);
    }
} catch (Throwable $e) {
    out(['ok' => false, 'error' => $e->getMessage()]);
}
