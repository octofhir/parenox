(ns portable.map-seq-cons)

(let [live (transient {:a 1})
      predicate clojure.core/map?]
  (prn [:map-predicate (map? nil) (map? {}) (map? []) (map? (find {:k 1} :k))
        (map? clojure.lang.PersistentQueue/EMPTY) (predicate live)
        ((fn [f x] (f x)) predicate (persistent! live))]))

(defn view [m]
  (let [entries (seq m)
        leading (first entries)]
    [entries (key leading) (val leading)
     (instance? clojure.lang.MapEntry leading)
     (first m) (second m) (rest m) (next m) (nnext m)]))

(let [m (with-meta {:a nil nil :found :b false} {:source :keep})]
  (prn [:views (view m)])
  (prn [:metadata (meta m) (meta (seq m)) (meta (rest m))])
  (prn [:empty (seq {}) (first {}) (second {}) (rest {}) (next {}) (nnext {})
        (rest {:only nil}) (next {:only nil})])
  (prn [:into (into [] (seq m)) (into {} (rest m))])
  (prn [:lazy-map-head (key (first (lazy-seq m))) (val (first (lazy-seq m)))])
  (let [entries (concat m '([:tail 3]))]
    (prn [:concat (key (first entries)) (key (second entries))
          (first (nnext entries)) (count entries)]))
  (let [joined (cons :start m)]
    (prn [:map-tail (first joined) (key (second joined))
          (val (second joined)) (count joined)])))

(defn delayed [tag]
  (lazy-seq (prn [:force tag]) [:tail :finish]))

(let [joined (cons (do (prn :head-argument) :head)
                   (do (prn :tail-argument) (delayed :rest)))]
  (prn :constructed)
  (prn [:head (first joined)])
  (let [tail (rest joined)]
    (prn :rest-taken)
    (prn [:rest-first (first tail) (first tail)]))
  (prn [:second (second joined) (count joined)]))

(defn compiled-next [tail]
  (let [make clojure.core/cons
        joined (make :other tail)]
    (prn :next-constructed)
    (first (next joined))))
(prn [:next (compiled-next (delayed :next))])

(let [single (cons nil nil)]
  (prn [:single (nil? (seq single)) (first single) (count single)
        (count (rest single)) (next single)]))
