/*
 * cascabel_sqlite.c: the only code that calls SQLite on db_sqlite's behalf. TRUSTED CODE: no
 * proof covers it. src/ffi.rt declares each function here with its contract, and
 * docs/sqlite-verification.md reviews each one.
 *
 * WHY IT EXISTS. Under a verdict, every import's contract is an axiom that has to hold of EVERY
 * call: at any arguments its clauses allow, in any run, on any threads at once
 * (rattle/compiler/backend/abi/ffi/README.md, "Writing an axiom"; rattle/logic/foreign/README.md).
 * SQLite's own API cannot meet that: a `sqlite3*` or `sqlite3_stmt*` is valid only while it is
 * open, and only on one thread at a time, and Rattle cannot protect a C pointer (only
 * `extern "Rust"` types are protected). So db_sqlite never holds a SQLite pointer. It holds a
 * HANDLE ID, a plain u64, and every function below
 *
 *   1. looks the id up in a registry of live handles, and does nothing but return an error
 *      (SQLITE_MISUSE, or 0 / SQLITE_NULL for the readers) when it names no live handle of the
 *      right kind: an id that was never issued, one already closed or finalized, 0, or any
 *      other u64;
 *   2. holds the connection's own mutex for the whole call, so one connection and the
 *      statements prepared on it are never used by two threads at once (SQLite's rule in
 *      multi-thread mode, SQLITE_THREADSAFE=2 with SQLITE_OPEN_NOMUTEX); and
 *   3. for a column read, checks that the statement is on a row and the column is in range,
 *      which SQLite leaves undefined otherwise.
 *
 * So each function is memory safe, and touches no memory but its own arguments' slices and
 * out-parameters, at EVERY argument value and on any threads at once. That is what makes each
 * axiom in src/ffi.rt true as Rattle reads it, with no assumption about how the caller uses ids.
 *
 * Ids are (generation << 32) | (slot + 1). A slot's generation grows every time it is freed, so
 * a stale id is refused. (After 2^32 frees of one slot a stale id could name a newer handle in
 * the same slot. That is still a live handle of the right kind, used under its own lock, so it
 * stays memory safe; it is only the wrong statement, which db_sqlite never asks for.)
 *
 * LIFETIMES. A connection record is reference counted: one reference while its id is live, one
 * per live statement prepared on it, and one per call in progress. The SQLite connection is
 * closed (sqlite3_close_v2) only when the count reaches 0, so it is never closed under a live
 * statement or a running call, and closing an id with statements still live just defers that.
 *
 * LOCKS. `registry_lock` guards the registry and every reference count. A connection's `lock`
 * guards the SQLite connection and its statements. The order is always connection lock, then
 * registry lock, never the reverse; no two connection locks are ever held at once. A call
 *   - pins the record (registry lock: look the id up, count a reference),
 *   - takes the connection lock,
 *   - looks the id up again (registry lock): it may have been closed or finalized while this
 *     call waited, and closing or finalizing happens only under the connection lock, so after
 *     this second look the handle stays live until the call ends,
 *   - calls SQLite, releases the connection lock, and unpins (closing the connection if that
 *     was the last reference).
 *
 * With CASCABEL_SQLITE_HEADER defined (Bazel and the amalgamation build pass it, with the
 * amalgamation's folder on the include path), the prototypes come from sqlite3.h, so the C
 * compiler checks them. Without it (a build against the system's libsqlite3.so.0, which has no
 * header on this host) they are declared below, copied from sqlite3.h 3.55.0.
 */
#include <limits.h>
#include <pthread.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#ifdef CASCABEL_SQLITE_HEADER
#include "sqlite3.h"
#else
typedef struct sqlite3 sqlite3;
typedef struct sqlite3_stmt sqlite3_stmt;
typedef long long int sqlite3_int64;
typedef unsigned long long int sqlite3_uint64;
typedef void (*sqlite3_destructor_type)(void *);
int sqlite3_threadsafe(void);
int sqlite3_open_v2(const char *filename, sqlite3 **ppDb, int flags, const char *zVfs);
int sqlite3_close_v2(sqlite3 *);
int sqlite3_busy_timeout(sqlite3 *, int ms);
int sqlite3_extended_result_codes(sqlite3 *, int onoff);
int sqlite3_extended_errcode(sqlite3 *db);
const char *sqlite3_errmsg(sqlite3 *);
sqlite3_int64 sqlite3_changes64(sqlite3 *);
sqlite3_int64 sqlite3_last_insert_rowid(sqlite3 *);
int sqlite3_prepare_v2(sqlite3 *db, const char *zSql, int nByte, sqlite3_stmt **ppStmt,
                       const char **pzTail);
int sqlite3_step(sqlite3_stmt *);
int sqlite3_reset(sqlite3_stmt *pStmt);
int sqlite3_clear_bindings(sqlite3_stmt *);
int sqlite3_stmt_busy(sqlite3_stmt *);
int sqlite3_finalize(sqlite3_stmt *pStmt);
int sqlite3_bind_null(sqlite3_stmt *, int);
int sqlite3_bind_int64(sqlite3_stmt *, int, sqlite3_int64);
int sqlite3_bind_double(sqlite3_stmt *, int, double);
int sqlite3_bind_text64(sqlite3_stmt *, int, const char *, sqlite3_uint64,
                        void (*)(void *), unsigned char encoding);
int sqlite3_bind_blob64(sqlite3_stmt *, int, const void *, sqlite3_uint64, void (*)(void *));
int sqlite3_column_count(sqlite3_stmt *pStmt);
int sqlite3_column_type(sqlite3_stmt *, int iCol);
sqlite3_int64 sqlite3_column_int64(sqlite3_stmt *, int iCol);
double sqlite3_column_double(sqlite3_stmt *, int iCol);
int sqlite3_column_bytes(sqlite3_stmt *, int iCol);
const unsigned char *sqlite3_column_text(sqlite3_stmt *, int iCol);
const void *sqlite3_column_blob(sqlite3_stmt *, int iCol);
#define SQLITE_OK 0
#define SQLITE_NOMEM 7
#define SQLITE_TOOBIG 18
#define SQLITE_MISUSE 21
#define SQLITE_ROW 100
#define SQLITE_NULL 5
#define SQLITE_UTF8 1
#define SQLITE_TRANSIENT ((sqlite3_destructor_type)-1)
#endif

/* The two open-flag combinations db_sqlite uses (src/ffi.rt, OPEN_READ_WRITE / OPEN_READ_ONLY):
 * READWRITE|CREATE|NOMUTEX and READONLY|NOMUTEX. Any other value is refused. */
#define CASCABEL_OPEN_READ_WRITE 32774
#define CASCABEL_OPEN_READ_ONLY 32769

enum kind { FREE = 0, CONN = 1, STMT = 2 };

struct conn_rec {
    pthread_mutex_t lock; /* guards db and every statement prepared on it */
    sqlite3 *db;
    size_t refs; /* guarded by registry_lock */
};

struct stmt_rec {
    sqlite3_stmt *stmt;
    struct conn_rec *conn;
    int on_row; /* the last step returned SQLITE_ROW and nothing reset it; under conn->lock */
};

struct slot {
    uint32_t generation;
    uint8_t kind;
    void *rec; /* struct conn_rec * or struct stmt_rec * */
};

static pthread_mutex_t registry_lock = PTHREAD_MUTEX_INITIALIZER;
static struct slot *slots;    /* under registry_lock */
static uint32_t slot_count;   /* under registry_lock */
static uint32_t *free_slots;  /* under registry_lock: a stack of free slot indexes */
static uint32_t free_count;   /* under registry_lock */
static uint32_t slot_capacity;

/* Under registry_lock: the record that `id` names if it is live and of `kind`, else NULL. */
static void *lookup_locked(uint64_t id, enum kind kind) {
    uint32_t low = (uint32_t)id;
    uint32_t generation = (uint32_t)(id >> 32);
    if (low == 0 || low - 1 >= slot_count) {
        return NULL;
    }
    struct slot *s = &slots[low - 1];
    if (s->kind != kind || s->generation != generation) {
        return NULL;
    }
    return s->rec;
}

/* Under registry_lock: registers `rec` and returns its new id, or 0 when out of memory. */
static uint64_t insert_locked(enum kind kind, void *rec) {
    uint32_t index;
    if (free_count > 0) {
        index = free_slots[--free_count];
    } else {
        if (slot_count == slot_capacity) {
            uint32_t capacity = slot_capacity == 0 ? 64 : slot_capacity * 2;
            if (capacity <= slot_capacity || capacity >= UINT32_MAX / 2) {
                return 0;
            }
            struct slot *more = realloc(slots, (size_t)capacity * sizeof *more);
            if (more == NULL) {
                return 0;
            }
            slots = more;
            uint32_t *more_free = realloc(free_slots, (size_t)capacity * sizeof *more_free);
            if (more_free == NULL) {
                return 0;
            }
            free_slots = more_free;
            slot_capacity = capacity;
        }
        index = slot_count++;
        slots[index].generation = 1;
    }
    slots[index].kind = (uint8_t)kind;
    slots[index].rec = rec;
    return ((uint64_t)slots[index].generation << 32) | (uint64_t)(index + 1);
}

/* Under registry_lock: frees the slot of a live `id` (the caller has just looked it up). */
static void remove_locked(uint64_t id) {
    uint32_t index = (uint32_t)id - 1;
    slots[index].kind = FREE;
    slots[index].rec = NULL;
    slots[index].generation++;
    if (slots[index].generation == 0) {
        slots[index].generation = 1;
    }
    free_slots[free_count++] = index;
}

/* Closes and frees a connection record that no one references any more. */
static void destroy(struct conn_rec *c) {
    sqlite3_close_v2(c->db);
    pthread_mutex_destroy(&c->lock);
    free(c);
}

/* Drops `n` references to `c`, and destroys it if they were the last. */
static void unref(struct conn_rec *c, size_t n) {
    int last;
    pthread_mutex_lock(&registry_lock);
    c->refs -= n;
    last = c->refs == 0;
    pthread_mutex_unlock(&registry_lock);
    if (last) {
        destroy(c);
    }
}

/* Pins the connection record behind `id` (a connection or a statement id): counts a reference
 * so that it stays allocated while the caller waits for its lock. NULL if `id` is not live. */
static struct conn_rec *pin(uint64_t id, enum kind kind) {
    struct conn_rec *c = NULL;
    pthread_mutex_lock(&registry_lock);
    void *rec = lookup_locked(id, kind);
    if (rec != NULL) {
        c = kind == CONN ? (struct conn_rec *)rec : ((struct stmt_rec *)rec)->conn;
        c->refs++;
    }
    pthread_mutex_unlock(&registry_lock);
    return c;
}

/* Under c->lock: the record of `id` if it is still live and belongs to `c`, else NULL. */
static void *recheck(uint64_t id, enum kind kind, struct conn_rec *c) {
    void *rec;
    pthread_mutex_lock(&registry_lock);
    rec = lookup_locked(id, kind);
    if (rec != NULL) {
        struct conn_rec *owner = kind == CONN ? (struct conn_rec *)rec : ((struct stmt_rec *)rec)->conn;
        if (owner != c) {
            rec = NULL;
        }
    }
    pthread_mutex_unlock(&registry_lock);
    return rec;
}

/* Runs BODY with `db` bound to the live connection `id`, under its lock; else `result` keeps
 * FAIL. Declares `result`. */
#define WITH_CONN(id, type, fail, body)                                  \
    type result = (fail);                                                \
    struct conn_rec *c_ = pin((id), CONN);                               \
    if (c_ != NULL) {                                                    \
        pthread_mutex_lock(&c_->lock);                                   \
        if (recheck((id), CONN, c_) != NULL) {                           \
            sqlite3 *db = c_->db;                                        \
            body                                                         \
        }                                                                \
        pthread_mutex_unlock(&c_->lock);                                 \
        unref(c_, 1);                                                    \
    }                                                                    \
    return result

/* As WITH_CONN, with `s` bound to the live statement record `id`. */
#define WITH_STMT(id, type, fail, body)                                  \
    type result = (fail);                                                \
    struct conn_rec *c_ = pin((id), STMT);                               \
    if (c_ != NULL) {                                                    \
        pthread_mutex_lock(&c_->lock);                                   \
        struct stmt_rec *s = recheck((id), STMT, c_);                    \
        if (s != NULL) {                                                 \
            body                                                         \
        }                                                                \
        pthread_mutex_unlock(&c_->lock);                                 \
        unref(c_, 1);                                                    \
    }                                                                    \
    return result

/* Under the statement's connection lock: is `column` a column of the current row? */
static int readable(struct stmt_rec *s, int column) {
    return s->on_row && column >= 0 && column < sqlite3_column_count(s->stmt);
}

/* ---------------------------------------------------------------------------------------- */
/* Connections */

/*
 * Opens a database. `path` must be the file name followed by exactly one NUL, at its end, and
 * `flags` one of the two combinations above; otherwise nothing is opened and SQLITE_MISUSE is
 * returned. `*out` is always written: 0, or the id of a connection that the caller closes with
 * cascabel_sqlite_close whatever the result (as SQLite's rule for sqlite3_open_v2 is). Refused
 * too if the linked SQLite was built with no mutexes (SQLITE_THREADSAFE=0), since then this
 * file's locks could not make it safe on several threads.
 */
int cascabel_sqlite_open(const uint8_t *path, size_t path_len, uint64_t *out, int flags) {
    sqlite3 *db = NULL;
    struct conn_rec *c;
    uint64_t id;
    int rc;
    *out = 0;
    if (flags != CASCABEL_OPEN_READ_WRITE && flags != CASCABEL_OPEN_READ_ONLY) {
        return SQLITE_MISUSE;
    }
    if (path_len == 0 || path[path_len - 1] != 0 || memchr(path, 0, path_len - 1) != NULL) {
        return SQLITE_MISUSE;
    }
    if (sqlite3_threadsafe() == 0) {
        return SQLITE_MISUSE;
    }
    rc = sqlite3_open_v2((const char *)path, &db, flags, NULL);
    if (db == NULL) {
        return rc == SQLITE_OK ? SQLITE_NOMEM : rc;
    }
    c = malloc(sizeof *c);
    if (c == NULL || pthread_mutex_init(&c->lock, NULL) != 0) {
        free(c);
        sqlite3_close_v2(db);
        return SQLITE_NOMEM;
    }
    c->db = db;
    c->refs = 1; /* the id's own reference */
    pthread_mutex_lock(&registry_lock);
    id = insert_locked(CONN, c);
    pthread_mutex_unlock(&registry_lock);
    if (id == 0) {
        destroy(c);
        return SQLITE_NOMEM;
    }
    *out = id;
    return rc;
}

/*
 * Retires a connection id. The SQLite connection is closed once no statement prepared on it is
 * live and no call is using it (at once, when db_sqlite has finalized them all, as it does).
 * Returns SQLITE_OK, or SQLITE_MISUSE for an id that names no live connection.
 */
int cascabel_sqlite_close(uint64_t id) {
    int closed = 0;
    struct conn_rec *c = pin(id, CONN);
    if (c == NULL) {
        return SQLITE_MISUSE;
    }
    pthread_mutex_lock(&c->lock);
    pthread_mutex_lock(&registry_lock);
    if (lookup_locked(id, CONN) == c) {
        remove_locked(id);
        closed = 1;
    }
    pthread_mutex_unlock(&registry_lock);
    pthread_mutex_unlock(&c->lock);
    /* The pin, and the id's own reference if this call retired it. */
    unref(c, closed ? 2 : 1);
    return closed ? SQLITE_OK : SQLITE_MISUSE;
}

int cascabel_sqlite_busy_timeout(uint64_t id, int millis) {
    WITH_CONN(id, int, SQLITE_MISUSE, { result = sqlite3_busy_timeout(db, millis); });
}

int cascabel_sqlite_extended_result_codes(uint64_t id, int on) {
    WITH_CONN(id, int, SQLITE_MISUSE, { result = sqlite3_extended_result_codes(db, on); });
}

int cascabel_sqlite_extended_errcode(uint64_t id) {
    WITH_CONN(id, int, SQLITE_MISUSE, { result = sqlite3_extended_errcode(db); });
}

int64_t cascabel_sqlite_changes(uint64_t id) {
    WITH_CONN(id, int64_t, 0, { result = (int64_t)sqlite3_changes64(db); });
}

int64_t cascabel_sqlite_last_insert_rowid(uint64_t id) {
    WITH_CONN(id, int64_t, 0, { result = (int64_t)sqlite3_last_insert_rowid(db); });
}

/*
 * Copies the connection's current error message, up to its NUL or out_len bytes, into `out`.
 * Returns the number of bytes copied (at most out_len); 0 for an id that is not live. The
 * message pointer is used only under the connection lock, before any other call on it.
 */
size_t cascabel_sqlite_errmsg(uint64_t id, uint8_t *out, size_t out_len) {
    WITH_CONN(id, size_t, 0, {
        const char *message = sqlite3_errmsg(db);
        size_t n = 0;
        while (message != NULL && n < out_len && message[n] != 0) {
            out[n] = (uint8_t)message[n];
            n++;
        }
        result = n;
    });
}

/*
 * Prepares the first statement of `sql` (sql_len bytes, no NUL needed) on connection `id`.
 * `*out` is always written: 0 on error or for text with no statement, else the id of a
 * statement to finalize with cascabel_sqlite_finalize. SQLITE_TOOBIG past 2^31 - 1 bytes.
 * pzTail is NULL, and SQLite keeps its own copy of the text.
 */
int cascabel_sqlite_prepare(uint64_t id, const uint8_t *sql, size_t sql_len, uint64_t *out) {
    *out = 0;
    if (sql_len > (size_t)INT_MAX) {
        return SQLITE_TOOBIG;
    }
    WITH_CONN(id, int, SQLITE_MISUSE, {
        sqlite3_stmt *stmt = NULL;
        result = sqlite3_prepare_v2(db, (const char *)sql, (int)sql_len, &stmt, NULL);
        if (stmt != NULL) {
            struct stmt_rec *s = malloc(sizeof *s);
            uint64_t sid = 0;
            if (s != NULL) {
                s->stmt = stmt;
                s->conn = c_;
                s->on_row = 0;
                pthread_mutex_lock(&registry_lock);
                sid = insert_locked(STMT, s);
                if (sid != 0) {
                    c_->refs++; /* the statement's reference */
                }
                pthread_mutex_unlock(&registry_lock);
            }
            if (sid == 0) {
                free(s);
                sqlite3_finalize(stmt);
                result = SQLITE_NOMEM;
            } else {
                *out = sid;
            }
        }
    });
}

/* ---------------------------------------------------------------------------------------- */
/* Statements */

/* Frees a statement and retires its id. SQLITE_MISUSE for an id that is not live. */
int cascabel_sqlite_finalize(uint64_t id) {
    struct stmt_rec *s = NULL;
    struct conn_rec *c = pin(id, STMT);
    if (c == NULL) {
        return SQLITE_MISUSE;
    }
    pthread_mutex_lock(&c->lock);
    pthread_mutex_lock(&registry_lock);
    s = lookup_locked(id, STMT);
    if (s != NULL && s->conn == c) {
        remove_locked(id);
    } else {
        s = NULL;
    }
    pthread_mutex_unlock(&registry_lock);
    if (s != NULL) {
        sqlite3_finalize(s->stmt);
        free(s);
    }
    pthread_mutex_unlock(&c->lock);
    /* The pin, and the statement's reference if this call retired it. */
    unref(c, s != NULL ? 2 : 1);
    return s != NULL ? SQLITE_OK : SQLITE_MISUSE;
}

int cascabel_sqlite_step(uint64_t id) {
    WITH_STMT(id, int, SQLITE_MISUSE, {
        result = sqlite3_step(s->stmt);
        s->on_row = result == SQLITE_ROW;
    });
}

int cascabel_sqlite_reset(uint64_t id) {
    WITH_STMT(id, int, SQLITE_MISUSE, {
        s->on_row = 0;
        result = sqlite3_reset(s->stmt);
    });
}

/*
 * Sets every parameter to NULL. Refused with SQLITE_MISUSE, touching nothing, while the
 * statement is running (stepped and neither reset nor finished): sqlite3_clear_bindings frees
 * the bound values without checking that, and OP_Variable leaves the current row's registers
 * pointing into them (MEM_Static), so a later column read or step would read freed memory.
 * sqlite3_bind_* need no such check: SQLite itself refuses them unless the statement is ready.
 */
int cascabel_sqlite_clear_bindings(uint64_t id) {
    WITH_STMT(id, int, SQLITE_MISUSE, {
        if (s->on_row || sqlite3_stmt_busy(s->stmt)) {
            result = SQLITE_MISUSE;
        } else {
            result = sqlite3_clear_bindings(s->stmt);
        }
    });
}

int cascabel_sqlite_bind_null(uint64_t id, int index) {
    WITH_STMT(id, int, SQLITE_MISUSE, { result = sqlite3_bind_null(s->stmt, index); });
}

int cascabel_sqlite_bind_int64(uint64_t id, int index, int64_t value) {
    WITH_STMT(id, int, SQLITE_MISUSE, { result = sqlite3_bind_int64(s->stmt, index, (sqlite3_int64)value); });
}

int cascabel_sqlite_bind_double(uint64_t id, int index, double value) {
    WITH_STMT(id, int, SQLITE_MISUSE, { result = sqlite3_bind_double(s->stmt, index, value); });
}

/*
 * Binds parameter `index` to the text `text` (text_len bytes, UTF-8). SQLITE_TRANSIENT: SQLite
 * copies the bytes before it returns and keeps no pointer to them. A NULL `text` (which C may
 * be given for an empty slice) binds empty text, never NULL.
 */
int cascabel_sqlite_bind_text(uint64_t id, int index, const uint8_t *text, size_t text_len) {
    static const char empty[1] = {0};
    const char *bytes = text != NULL ? (const char *)text : empty;
    WITH_STMT(id, int, SQLITE_MISUSE, {
        result = sqlite3_bind_text64(s->stmt, index, bytes, (sqlite3_uint64)text_len, SQLITE_TRANSIENT,
                                     SQLITE_UTF8);
    });
}

/* As cascabel_sqlite_bind_text, for a blob. An empty slice binds a zero-length blob. */
int cascabel_sqlite_bind_blob(uint64_t id, int index, const uint8_t *data, size_t data_len) {
    static const uint8_t empty[1] = {0};
    const void *bytes = data != NULL ? (const void *)data : (const void *)empty;
    WITH_STMT(id, int, SQLITE_MISUSE, {
        result = sqlite3_bind_blob64(s->stmt, index, bytes, (sqlite3_uint64)data_len, SQLITE_TRANSIENT);
    });
}

/* The number of columns in the statement's result; 0 for an id that is not live. */
int cascabel_sqlite_column_count(uint64_t id) {
    WITH_STMT(id, int, 0, {
        int n = sqlite3_column_count(s->stmt);
        result = n < 0 ? 0 : n;
    });
}

/* The type of a column of the current row; SQLITE_NULL when there is no such column or row. */
int cascabel_sqlite_column_type(uint64_t id, int column) {
    WITH_STMT(id, int, SQLITE_NULL, {
        if (readable(s, column)) {
            result = sqlite3_column_type(s->stmt, column);
        }
    });
}

int64_t cascabel_sqlite_column_int64(uint64_t id, int column) {
    WITH_STMT(id, int64_t, 0, {
        if (readable(s, column)) {
            result = (int64_t)sqlite3_column_int64(s->stmt, column);
        }
    });
}

double cascabel_sqlite_column_double(uint64_t id, int column) {
    WITH_STMT(id, double, 0.0, {
        if (readable(s, column)) {
            result = sqlite3_column_double(s->stmt, column);
        }
    });
}

/* The length in bytes of a TEXT or BLOB column of the current row; 0 when not readable. */
int cascabel_sqlite_column_bytes(uint64_t id, int column) {
    WITH_STMT(id, int, 0, {
        if (readable(s, column)) {
            int n = sqlite3_column_bytes(s->stmt, column);
            result = n < 0 ? 0 : n;
        }
    });
}

/* Copies min(bytes, out_len) bytes from p into out; returns that count. */
static size_t copy_out(const void *p, int bytes, uint8_t *out, size_t out_len) {
    size_t n;
    if (p == NULL || bytes <= 0) {
        return 0;
    }
    n = (size_t)bytes < out_len ? (size_t)bytes : out_len;
    if (n > 0) {
        memcpy(out, p, n);
    }
    return n;
}

/*
 * Copies a TEXT column of the current row: sqlite3_column_text, then sqlite3_column_bytes (the
 * order sqlite3.h recommends), then at most out_len of those bytes into `out`. Returns the
 * number copied, 0 when the column is not readable. SQLite's pointer is used only inside this
 * call, under the connection lock, before any other call on the statement.
 */
size_t cascabel_sqlite_column_text(uint64_t id, int column, uint8_t *out, size_t out_len) {
    WITH_STMT(id, size_t, 0, {
        if (readable(s, column)) {
            const unsigned char *p = sqlite3_column_text(s->stmt, column);
            int bytes = sqlite3_column_bytes(s->stmt, column);
            result = copy_out(p, bytes, out, out_len);
        }
    });
}

/* As cascabel_sqlite_column_text, for a BLOB column (sqlite3_column_blob). */
size_t cascabel_sqlite_column_blob(uint64_t id, int column, uint8_t *out, size_t out_len) {
    WITH_STMT(id, size_t, 0, {
        if (readable(s, column)) {
            const void *p = sqlite3_column_blob(s->stmt, column);
            int bytes = sqlite3_column_bytes(s->stmt, column);
            result = copy_out(p, bytes, out, out_len);
        }
    });
}
