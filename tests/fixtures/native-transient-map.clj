(ns portable.transient-map)

(defn edit! [t write!]
  (let [alias t
        returned (assoc! alias :new 2)]
    (prn [:aliases (count t) (count returned)])
    (write! returned nil :nil-key :a 10 :optional)))

(defn edit-map [base]
  (let [freeze clojure.core/persistent!
        t (transient base)
        final (edit! t clojure.core/assoc!)]
    (prn [:edited (count t) (count final)])
    (prn [:live (get t :a) (get final nil)
          (get t :optional :fallback) (get t :missing :fallback)])
    (freeze final)))

(let [base {:a 1 :keep-1 1 :keep-2 2 :keep-3 3 :keep-4 4}
      frozen (edit-map base)]
  (prn [:frozen (count frozen) (get frozen :a) (get frozen :new)
        (get frozen nil) (contains? frozen :optional) (get frozen :optional)])
  (prn [:original (count base) (get base :a) (contains? base :new)
        (contains? base nil)]))

(let [start clojure.core/transient
      t (start {})
      returned (assoc! t nil nil)]
  (prn [:direct (count t) (count returned) (= {nil nil} (persistent! returned))]))
