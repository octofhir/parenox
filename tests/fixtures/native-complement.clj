(ns portable.complement)

(let [make-op complement
      predicate (make-op (fn [& xs]
                           (prn [:predicate xs])
                           (first xs)))]
  (prn [:negated (predicate) (predicate false) (predicate 0 nil) (predicate [] 1 2)]))

(def limit 5)

(defn below [x]
  (< x limit))

(def negated-below (complement below))

(defn negate-captured [local]
  (complement (fn [x] (= local x))))

(prn [:before (negated-below 4) ((negate-captured :expected) :expected)])
(def limit 3)
(defn below [x] true)
(prn [:after (negated-below 4) ((negate-captured :expected) :other)])
(prn [:builtin ((complement nil?) nil) ((complement nil?) false)])
