(ns portable.identity)

(prn [:plain (identity (do (prn :one-argument) nil))
      (clojure.core/identity false) (identity 0)])

(defn pass [operation value]
  (operation value))

(defn escape [value]
  (identity (fn [] value)))

(let [data (with-meta {:k nil} {:source :original})
      saved (pass clojure.core/identity data)
      item (apply identity [(find saved :k)])]
  (prn [:values (= data saved) (meta saved)
        (key item) (val item) (instance? clojure.lang.MapEntry item)]))

(let [f (fn [x] (inc x))]
  (prn [:functions (= f (identity f)) (= f (pass identity f))
        ((escape 41)) ((apply identity [f]) 41)]))

(let [m (map (fn [x] (prn [:mapped x]) x) '(nil :value))
      a (pass identity m)
      b (apply identity [m])]
  (prn :map-created)
  (prn [:map-first (first a) (first m) (first b)])
  (prn [:map-last (last b) (last a)]))

(let [x (lazy-seq (prn :thunk) [:head :tail])
      y (identity x)
      z ((escape y))]
  (prn :lazy-created)
  (prn [:lazy-first (first z) (first x)])
  (prn [:lazy-last (last y) (last x)]))
