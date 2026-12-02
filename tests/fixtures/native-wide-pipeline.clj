(ns native.wide-pipeline)

(defn adjust
  "Updates an existing total while keeping its source."
  {:added "1.0"
   :arglists '([m k & deltas])}
  [m k & deltas]
  (if-let [entry (find m k)]
    (let [[k v] entry
          acc (transient m)]
      (if (zero? (count acc))
        m
        (with-meta (persistent! (assoc! acc k (apply + v deltas))) (meta m))))
    m))

(let [original (with-meta {:total 10 :missing nil} {:source :example})
      updated (adjust original :total 12 20)
      entry (clojure.lang.MapEntry. :total 42)]
  (prn [:pipeline updated (meta updated) original (find original :missing)
        (apply vector entry) (= entry [:total 42])])
  (prn [:collection
        (reduce-kv (fn [acc _ value] (if (nil? value) acc (+ acc value))) 0 updated)
        (reduce-kv + 0 [10 20])
        (into [] updated)
        (into (empty updated) [entry])
        (meta (into (empty updated) [entry]))
        (record? updated)
        (instance? clojure.lang.MapEntry entry)]))
