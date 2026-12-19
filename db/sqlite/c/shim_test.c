/*
 * shim_test.c: an adversarial test of c/cascabel_sqlite.c, run by scripts/shim-test.sh (under
 * AddressSanitizer + UBSan, and again under ThreadSanitizer). It calls every function the way
 * src/ffi.rt's axioms allow (any u64 as an id, any column, any thread) and checks that each one
 * refuses what is not live, and never crashes, leaks or races. NOT part of any image.
 */
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int cascabel_sqlite_open(const uint8_t *path, size_t path_len, uint64_t *out, int flags);
int cascabel_sqlite_close(uint64_t id);
int cascabel_sqlite_busy_timeout(uint64_t id, int millis);
int cascabel_sqlite_extended_result_codes(uint64_t id, int on);
int cascabel_sqlite_extended_errcode(uint64_t id);
int64_t cascabel_sqlite_changes(uint64_t id);
int64_t cascabel_sqlite_last_insert_rowid(uint64_t id);
size_t cascabel_sqlite_errmsg(uint64_t id, uint8_t *out, size_t out_len);
int cascabel_sqlite_prepare(uint64_t id, const uint8_t *sql, size_t sql_len, uint64_t *out);
int cascabel_sqlite_finalize(uint64_t id);
int cascabel_sqlite_step(uint64_t id);
int cascabel_sqlite_reset(uint64_t id);
int cascabel_sqlite_clear_bindings(uint64_t id);
int cascabel_sqlite_bind_null(uint64_t id, int index);
int cascabel_sqlite_bind_int64(uint64_t id, int index, int64_t value);
int cascabel_sqlite_bind_double(uint64_t id, int index, double value);
int cascabel_sqlite_bind_text(uint64_t id, int index, const uint8_t *text, size_t text_len);
int cascabel_sqlite_bind_blob(uint64_t id, int index, const uint8_t *data, size_t data_len);
int cascabel_sqlite_column_count(uint64_t id);
int cascabel_sqlite_column_type(uint64_t id, int column);
int64_t cascabel_sqlite_column_int64(uint64_t id, int column);
double cascabel_sqlite_column_double(uint64_t id, int column);
int cascabel_sqlite_column_bytes(uint64_t id, int column);
size_t cascabel_sqlite_column_text(uint64_t id, int column, uint8_t *out, size_t out_len);
size_t cascabel_sqlite_column_blob(uint64_t id, int column, uint8_t *out, size_t out_len);

#define OK 0
#define MISUSE 21
#define ROW 100
#define DONE 101
#define RW 32774
#define RO 32769

static int failures;
static int checks;
#define CHECK(cond)                                                              \
    do {                                                                         \
        checks++;                                                                \
        if (!(cond)) {                                                           \
            failures++;                                                          \
            fprintf(stderr, "shim_test: FAILED line %d: %s\n", __LINE__, #cond); \
        }                                                                        \
    } while (0)

static char dir[4096];

static uint64_t open_db(const char *name, int flags) {
    char path[4200];
    uint64_t db = 0;
    snprintf(path, sizeof path, "%s/%s", dir, name);
    int rc = cascabel_sqlite_open((const uint8_t *)path, strlen(path) + 1, &db, flags);
    CHECK(rc == OK);
    CHECK(db != 0);
    return db;
}

static uint64_t prepare(uint64_t db, const char *sql) {
    uint64_t stmt = 0;
    int rc = cascabel_sqlite_prepare(db, (const uint8_t *)sql, strlen(sql), &stmt);
    CHECK(rc == OK);
    CHECK(stmt != 0);
    return stmt;
}

static void exec(uint64_t db, const char *sql) {
    uint64_t stmt = prepare(db, sql);
    CHECK(cascabel_sqlite_step(stmt) == DONE);
    CHECK(cascabel_sqlite_finalize(stmt) == OK);
}

/* Every function, at ids that are not live: refused, nothing touched. */
static void every_function_refuses(uint64_t id) {
    uint8_t buffer[8] = {7, 7, 7, 7, 7, 7, 7, 7};
    uint64_t out = 99;
    CHECK(cascabel_sqlite_close(id) == MISUSE);
    CHECK(cascabel_sqlite_busy_timeout(id, 10) == MISUSE);
    CHECK(cascabel_sqlite_extended_result_codes(id, 1) == MISUSE);
    CHECK(cascabel_sqlite_extended_errcode(id) == MISUSE);
    CHECK(cascabel_sqlite_changes(id) == 0);
    CHECK(cascabel_sqlite_last_insert_rowid(id) == 0);
    CHECK(cascabel_sqlite_errmsg(id, buffer, sizeof buffer) == 0);
    CHECK(cascabel_sqlite_prepare(id, (const uint8_t *)"SELECT 1", 8, &out) == MISUSE);
    CHECK(out == 0);
    CHECK(cascabel_sqlite_finalize(id) == MISUSE);
    CHECK(cascabel_sqlite_step(id) == MISUSE);
    CHECK(cascabel_sqlite_reset(id) == MISUSE);
    CHECK(cascabel_sqlite_clear_bindings(id) == MISUSE);
    CHECK(cascabel_sqlite_bind_null(id, 1) == MISUSE);
    CHECK(cascabel_sqlite_bind_int64(id, 1, 5) == MISUSE);
    CHECK(cascabel_sqlite_bind_double(id, 1, 0.5) == MISUSE);
    CHECK(cascabel_sqlite_bind_text(id, 1, (const uint8_t *)"x", 1) == MISUSE);
    CHECK(cascabel_sqlite_bind_blob(id, 1, (const uint8_t *)"x", 1) == MISUSE);
    CHECK(cascabel_sqlite_column_count(id) == 0);
    CHECK(cascabel_sqlite_column_type(id, 0) == 5);
    CHECK(cascabel_sqlite_column_int64(id, 0) == 0);
    CHECK(cascabel_sqlite_column_double(id, 0) == 0.0);
    CHECK(cascabel_sqlite_column_bytes(id, 0) == 0);
    CHECK(cascabel_sqlite_column_text(id, 0, buffer, sizeof buffer) == 0);
    CHECK(cascabel_sqlite_column_blob(id, 0, buffer, sizeof buffer) == 0);
    for (size_t i = 0; i < sizeof buffer; i++) {
        CHECK(buffer[i] == 7);
    }
}

static void forged_and_stale(void) {
    uint64_t forged[] = {0, 1, 2, 0xffffffffu, 0x100000001ull, 0xdeadbeefcafef00dull, UINT64_MAX};
    for (size_t i = 0; i < sizeof forged / sizeof forged[0]; i++) {
        every_function_refuses(forged[i]);
    }
    uint64_t db = open_db("stale.sqlite3", RW);
    uint64_t stmt = prepare(db, "SELECT 1");
    /* A statement id is not a connection id, and the reverse. */
    CHECK(cascabel_sqlite_close(stmt) == MISUSE);
    CHECK(cascabel_sqlite_step(db) == MISUSE);
    CHECK(cascabel_sqlite_finalize(db) == MISUSE);
    CHECK(cascabel_sqlite_finalize(stmt) == OK);
    every_function_refuses(stmt); /* finalized: stale, including a second finalize */
    /* A new statement in the same slot gets another id; the stale one stays refused. */
    uint64_t again = prepare(db, "SELECT 2");
    CHECK(again != stmt);
    CHECK(cascabel_sqlite_step(stmt) == MISUSE);
    CHECK(cascabel_sqlite_step(again) == ROW);
    CHECK(cascabel_sqlite_finalize(again) == OK);
    CHECK(cascabel_sqlite_close(db) == OK);
    every_function_refuses(db); /* closed: stale, including a second close */
}

static void bad_open_arguments(void) {
    uint64_t db = 5;
    char path[4200];
    snprintf(path, sizeof path, "%s/x.sqlite3", dir);
    size_t n = strlen(path);
    CHECK(cascabel_sqlite_open((const uint8_t *)path, n, &db, RW) == MISUSE); /* no NUL */
    CHECK(db == 0);
    CHECK(cascabel_sqlite_open((const uint8_t *)path, 0, &db, RW) == MISUSE); /* empty */
    CHECK(cascabel_sqlite_open((const uint8_t *)"a\0b", 4, &db, RW) == MISUSE); /* inner NUL */
    CHECK(cascabel_sqlite_open((const uint8_t *)path, n + 1, &db, 6) == MISUSE); /* other flags */
    CHECK(cascabel_sqlite_open((const uint8_t *)path, n + 1, &db, 0) == MISUSE);
    CHECK(db == 0);
    /* A failed open still gives an id, whose message can be read and which must be closed. */
    CHECK(cascabel_sqlite_open((const uint8_t *)"/nonexistent-dir/x.sqlite3", 27, &db, RO) != OK);
    if (db != 0) {
        uint8_t message[256];
        CHECK(cascabel_sqlite_errmsg(db, message, sizeof message) > 0);
        CHECK(cascabel_sqlite_close(db) == OK);
    }
}

static void columns_need_a_row(void) {
    uint8_t buffer[16];
    uint64_t db = open_db("columns.sqlite3", RW);
    uint64_t stmt = prepare(db, "SELECT 42, 'hello', x'0102', 1.5, NULL");
    CHECK(cascabel_sqlite_column_count(stmt) == 5);
    /* Not on a row yet. */
    CHECK(cascabel_sqlite_column_type(stmt, 0) == 5);
    CHECK(cascabel_sqlite_column_text(stmt, 1, buffer, sizeof buffer) == 0);
    CHECK(cascabel_sqlite_step(stmt) == ROW);
    CHECK(cascabel_sqlite_column_type(stmt, 0) == 1);
    CHECK(cascabel_sqlite_column_int64(stmt, 0) == 42);
    CHECK(cascabel_sqlite_column_bytes(stmt, 1) == 5);
    CHECK(cascabel_sqlite_column_text(stmt, 1, buffer, sizeof buffer) == 5);
    CHECK(memcmp(buffer, "hello", 5) == 0);
    CHECK(cascabel_sqlite_column_text(stmt, 1, buffer, 2) == 2); /* never past out_len */
    CHECK(cascabel_sqlite_column_text(stmt, 1, NULL, 0) == 0);
    CHECK(cascabel_sqlite_column_blob(stmt, 2, buffer, sizeof buffer) == 2);
    CHECK(cascabel_sqlite_column_double(stmt, 3) == 1.5);
    CHECK(cascabel_sqlite_column_type(stmt, 4) == 5);
    /* Out of range: refused. */
    CHECK(cascabel_sqlite_column_type(stmt, 5) == 5);
    CHECK(cascabel_sqlite_column_type(stmt, -1) == 5);
    CHECK(cascabel_sqlite_column_bytes(stmt, 1000000) == 0);
    CHECK(cascabel_sqlite_column_text(stmt, -7, buffer, sizeof buffer) == 0);
    /* After the last row, and after a reset: no row. */
    CHECK(cascabel_sqlite_step(stmt) == DONE);
    CHECK(cascabel_sqlite_column_int64(stmt, 0) == 0);
    CHECK(cascabel_sqlite_step(stmt) == ROW);
    CHECK(cascabel_sqlite_reset(stmt) == OK);
    CHECK(cascabel_sqlite_column_int64(stmt, 0) == 0);
    CHECK(cascabel_sqlite_finalize(stmt) == OK);
    CHECK(cascabel_sqlite_close(db) == OK);
}

static void binds(void) {
    uint8_t buffer[16];
    uint64_t db = open_db("binds.sqlite3", RW);
    exec(db, "CREATE TABLE IF NOT EXISTS t (a, b, c, d, e)");
    uint64_t ins = prepare(db, "INSERT INTO t VALUES (?, ?, ?, ?, ?)");
    CHECK(cascabel_sqlite_bind_int64(ins, 1, 7) == OK);
    CHECK(cascabel_sqlite_bind_text(ins, 2, NULL, 0) == OK); /* empty text, not NULL */
    CHECK(cascabel_sqlite_bind_blob(ins, 3, NULL, 0) == OK);
    CHECK(cascabel_sqlite_bind_double(ins, 4, 2.5) == OK);
    CHECK(cascabel_sqlite_bind_null(ins, 5) == OK);
    CHECK(cascabel_sqlite_bind_null(ins, 6) != OK); /* out of range: SQLITE_RANGE */
    CHECK(cascabel_sqlite_step(ins) == DONE);
    CHECK(cascabel_sqlite_changes(db) == 1);
    CHECK(cascabel_sqlite_last_insert_rowid(db) > 0);
    CHECK(cascabel_sqlite_finalize(ins) == OK);
    uint64_t sel = prepare(db, "SELECT typeof(b), typeof(c) FROM t");
    CHECK(cascabel_sqlite_step(sel) == ROW);
    CHECK(cascabel_sqlite_column_text(sel, 0, buffer, sizeof buffer) == 4);
    CHECK(memcmp(buffer, "text", 4) == 0);
    CHECK(cascabel_sqlite_column_text(sel, 1, buffer, sizeof buffer) == 4);
    CHECK(memcmp(buffer, "blob", 4) == 0);
    CHECK(cascabel_sqlite_finalize(sel) == OK);
    /* A failing prepare gives no statement, and the message is readable. */
    uint64_t none = 9;
    CHECK(cascabel_sqlite_prepare(db, (const uint8_t *)"SELEC nonsense", 14, &none) != OK);
    CHECK(none == 0);
    CHECK(cascabel_sqlite_extended_errcode(db) != OK);
    CHECK(cascabel_sqlite_errmsg(db, buffer, sizeof buffer) == sizeof buffer);
    CHECK(cascabel_sqlite_errmsg(db, buffer, 0) == 0);
    /* Text with no statement: OK and no statement. */
    CHECK(cascabel_sqlite_prepare(db, (const uint8_t *)"  ", 2, &none) == OK);
    CHECK(none == 0);
    CHECK(cascabel_sqlite_close(db) == OK);
}

/*
 * clear_bindings on a running statement is refused. SQLite's own sqlite3_clear_bindings frees
 * the bound values without checking the statement's state, while OP_Variable left the current
 * row's registers pointing into them (MEM_Static), so a column read, or the next step, would
 * read freed memory. The shim refuses it until a reset or the end of the statement; a value
 * large enough to escape lookaside makes AddressSanitizer see any such read.
 */
static void clear_bindings_needs_a_stopped_statement(void) {
    enum { BIG = 5000 };
    static uint8_t big[BIG];
    static uint8_t out[BIG + 100];
    memset(big, 'A', sizeof big);
    uint64_t db = open_db("clear.sqlite3", RW);
    const char *sqls[2] = {"SELECT ?1", "SELECT ?1 FROM (VALUES (1), (2))"};
    for (int k = 0; k < 2; k++) {
        uint64_t stmt = prepare(db, sqls[k]);
        CHECK(cascabel_sqlite_bind_text(stmt, 1, big, sizeof big) == OK);
        CHECK(cascabel_sqlite_step(stmt) == ROW);
        CHECK(cascabel_sqlite_clear_bindings(stmt) == MISUSE);
        CHECK(cascabel_sqlite_column_text(stmt, 0, out, sizeof out) == BIG);
        CHECK(memcmp(out, big, BIG) == 0);
        CHECK(cascabel_sqlite_column_bytes(stmt, 0) == BIG);
        CHECK(cascabel_sqlite_bind_blob(stmt, 1, big, 10) == MISUSE); /* SQLite's own refusal */
        if (k == 1) {
            CHECK(cascabel_sqlite_step(stmt) == ROW);
            CHECK(cascabel_sqlite_clear_bindings(stmt) == MISUSE);
            CHECK(cascabel_sqlite_column_blob(stmt, 0, out, sizeof out) == BIG);
            CHECK(memcmp(out, big, BIG) == 0);
        }
        CHECK(cascabel_sqlite_step(stmt) == DONE);
        /* Finished: clearing is allowed, and the next step runs with NULL. */
        CHECK(cascabel_sqlite_clear_bindings(stmt) == OK);
        CHECK(cascabel_sqlite_step(stmt) == ROW);
        CHECK(cascabel_sqlite_column_type(stmt, 0) == 5);
        CHECK(cascabel_sqlite_reset(stmt) == OK);
        /* Reset: allowed. */
        CHECK(cascabel_sqlite_bind_text(stmt, 1, big, sizeof big) == OK);
        CHECK(cascabel_sqlite_step(stmt) == ROW);
        CHECK(cascabel_sqlite_reset(stmt) == OK);
        CHECK(cascabel_sqlite_clear_bindings(stmt) == OK);
        CHECK(cascabel_sqlite_step(stmt) == ROW);
        CHECK(cascabel_sqlite_column_type(stmt, 0) == 5);
        CHECK(cascabel_sqlite_finalize(stmt) == OK);
    }
    CHECK(cascabel_sqlite_close(db) == OK);
}

/* Closing a connection with a live statement defers the close; the statement still works. */
static void close_before_finalize(void) {
    uint64_t db = open_db("defer.sqlite3", RW);
    uint64_t stmt = prepare(db, "SELECT 1");
    CHECK(cascabel_sqlite_close(db) == OK);
    every_function_refuses(db);
    CHECK(cascabel_sqlite_step(stmt) == ROW);
    CHECK(cascabel_sqlite_column_int64(stmt, 0) == 1);
    CHECK(cascabel_sqlite_finalize(stmt) == OK); /* the connection is closed here */
    every_function_refuses(stmt);
}

/* Threads hammer ONE connection and its statements, and race to finalize and close them. */
struct shared {
    uint64_t db;
    uint64_t stmts[4];
    int seed;
};

static void *hammer(void *arg) {
    struct shared *sh = arg;
    uint8_t buffer[32];
    unsigned r = (unsigned)sh->seed;
    for (int i = 0; i < 4000; i++) {
        r = r * 1103515245u + 12345u;
        uint64_t stmt = sh->stmts[(r >> 8) % 4];
        int column = (int)((r >> 16) % 4) - 1;
        switch ((r >> 4) % 9) {
        case 0: cascabel_sqlite_step(stmt); break;
        case 1: cascabel_sqlite_reset(stmt); break;
        case 2: cascabel_sqlite_column_text(stmt, column, buffer, sizeof buffer); break;
        case 3: cascabel_sqlite_column_bytes(stmt, column); break;
        case 4: cascabel_sqlite_column_int64(stmt, column); break;
        case 5:
            if (r & 1) {
                cascabel_sqlite_bind_int64(stmt, 1, i);
            } else {
                cascabel_sqlite_clear_bindings(stmt);
            }
            break;
        case 6: cascabel_sqlite_errmsg(sh->db, buffer, sizeof buffer); break;
        case 7: cascabel_sqlite_changes(sh->db); break;
        case 8:
            if (i > 3000) {
                cascabel_sqlite_finalize(stmt);
            }
            break;
        }
    }
    cascabel_sqlite_close(sh->db);
    return NULL;
}

static void threads(void) {
    for (int round = 0; round < 8; round++) {
        struct shared sh[8];
        pthread_t t[8];
        uint64_t db = open_db("threads.sqlite3", RW);
        exec(db, "CREATE TABLE IF NOT EXISTS n (x)");
        uint64_t stmts[4] = {
            prepare(db, "SELECT 1, 'abc', x'00ff', ?"),
            prepare(db, "SELECT x FROM n"),
            prepare(db, "INSERT INTO n VALUES (?)"),
            prepare(db, "SELECT count(*) FROM n"),
        };
        for (int k = 0; k < 8; k++) {
            sh[k].db = db;
            memcpy(sh[k].stmts, stmts, sizeof stmts);
            sh[k].seed = round * 8 + k + 1;
            CHECK(pthread_create(&t[k], NULL, hammer, &sh[k]) == 0);
        }
        for (int k = 0; k < 8; k++) {
            pthread_join(t[k], NULL);
        }
        for (int s = 0; s < 4; s++) {
            cascabel_sqlite_finalize(stmts[s]); /* whichever are still live */
            every_function_refuses(stmts[s]);
        }
        every_function_refuses(db);
    }
}

int main(int argc, char **argv) {
    if (argc != 2) {
        fprintf(stderr, "usage: shim_test DIR\n");
        return 2;
    }
    snprintf(dir, sizeof dir, "%s", argv[1]);
    forged_and_stale();
    bad_open_arguments();
    columns_need_a_row();
    binds();
    clear_bindings_needs_a_stopped_statement();
    close_before_finalize();
    threads();
    if (failures != 0) {
        fprintf(stderr, "shim_test: %d of %d checks failed\n", failures, checks);
        return 1;
    }
    printf("shim_test: all passed (%d checks)\n", checks);
    return 0;
}
