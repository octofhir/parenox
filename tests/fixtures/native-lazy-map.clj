(ns portable.lazy-map)

(defn traced [x]
  (prn [:step x])
  (inc x))

(let [m (map traced '(0 1 2 3))]
  (prn [:list-created (if m :truthy :falsey)])
  (prn [:seq (nil? (seq m))])
  (prn [:first (first m)])
  (prn [:second (second m)])
  (prn [:next (first (next m))])
  (prn [:nnext (first (nnext m))])
  (prn [:count (count m) (count m)]))

(defn inspect-vector []
  (let [m (map traced [4 5 6])]
    (prn :vector-created)
    [(first m) (first m) (empty? m)]))

(prn [:vector (inspect-vector)])
(let [m (map traced (clojure.lang.MapEntry. 7 8))]
  (prn :entry-created)
  (prn [:entry (first m) (second m) (nil? (nnext m))]))

(let [m (map traced nil)]
  (prn [:nil (if m :truthy :falsey) (first m) (empty? m)]))

(prn [:apply (apply (fn [prefix a b] [prefix a b]) :given (map traced '(9 10)))])

(let [m (map (fn [x]
               (when (or (= x 1) (= x 31) (= x 32) (= x 35))
                 (prn [:slice-step x]))
               x)
             (next [0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17
                    18 19 20 21 22 23 24 25 26 27 28 29 30 31 32 33 34 35]))]
  (prn :slice-created)
  (prn [:slice-first (first m)])
  (prn [:slice-count (count m)]))
